// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Checkbox, Dialog, DialogContent, FieldRow, Input, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { useEffect, useState, type ReactNode } from 'react';
import { DateTimeInput } from '../shared/date-input.tsx';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { contactKind, TASK_PRIORITIES } from '../records/kinds.ts';
import { askedFields, givenFields, lacks, NewField, useNewFiles } from '../records/new-fields.tsx';
import { useChange } from '../records/page/side-cards.tsx';
import { CreateFooter } from '../shared/create-dialog.tsx';
import { PeoplePicker } from '../shared/people.tsx';
import { RecordPicker } from '../shared/record-picker.tsx';
import { TASK_READS, type Project } from './shared.tsx';

const NO_PROJECT = 'none';

type Priority = NonNullable<ToolInput<'tasks.create'>['priority']>;

function DialogButtons({ busy, disabled, onCancel, label, testId }: { busy: boolean; disabled: boolean; onCancel: () => void; label: string; testId: string }) {
  return <CreateFooter onCancel={onCancel} action={label} disabled={disabled} busy={busy} testId={testId} />;
}

function FormDialog({ open, onClose, title, testId, refused, onSubmit, children }: { open: boolean; onClose: () => void; title: string; testId: string; refused: string | null; onSubmit: () => void; children: ReactNode }) {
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
          {refused ? <Notice tone="danger" title={t('crm.add.refused')} description={refused} /> : null}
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
  const [dueAt, setDueAt] = useState<string | null>(null);
  const [priority, setPriority] = useState<Priority>('normal');
  const [projectId, setProjectId] = useState(NO_PROJECT);
  const [contactId, setContactId] = useState<string | null>(null);
  const [assigneeIds, setAssigneeIds] = useState([api.session.userId]);
  const [typed, setTyped] = useState<Record<string, unknown>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [refused, setRefused] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const uploadFiles = useNewFiles();
  const asked = askedFields(useToolQuery('custom-fields.list', open ? { kind: 'task' } : null).data?.fields ?? [], typed);

  useEffect(() => {
    setTitle('');
    setDueAt(null);
    setPriority('normal');
    setProjectId(NO_PROJECT);
    setContactId(null);
    setAssigneeIds([api.session.userId]);
    setTyped({});
    setErrors({});
    setRefused(null);
  }, [open]);

  const save = async () => {
    setBusy(true);
    setErrors({});
    setRefused(null);
    const { fields, files } = givenFields(asked, typed);
    const input = {
      title: title.trim(),
      priority,
      ...(dueAt ? { dueAt } : {}),
      ...(projectId === NO_PROJECT ? {} : { projectId }),
      ...(contactId ? { recordIds: [contactId] } : {}),
      ...(assigneeIds.length ? { assigneeIds } : {}),
      ...(Object.keys(fields).length ? { fields } : {}),
    };
    const created = await change({
      tool: 'tasks.create',
      input,
      done: t('tasks.added', { title: input.title }),
      after: () => api.cache.invalidate(...TASK_READS),
      onError: (error) => {
        const said = error.under(['title', 'recordIds', 'assigneeIds', 'dueAt', 'priority', 'projectId', ...asked.map((f) => `fields.${f.key}`)]);
        setErrors(said.errors);
        setRefused(said.rest);
        return true;
      },
    });
    if (created) await uploadFiles(created.id, files);
    setBusy(false);
    if (created) onClose();
  };

  const missing = !title.trim() || asked.some((f) => lacks(f, typed));
  return (
    <FormDialog open={open} onClose={onClose} title={t('tasks.add.title')} testId="add-task" refused={refused} onSubmit={() => (missing ? undefined : void save())}>
      <FieldRow label={t('records.task.field.title')} htmlFor="task-title" error={errors['title']}>
        <Input id="task-title" autoFocus value={title} onChange={(e) => setTitle(e.target.value)} />
      </FieldRow>
      <FieldRow label={t('records.contact.one')} htmlFor="task-contact" error={errors['recordIds']}>
        <RecordPicker id="task-contact" kind={contactKind} value={contactId} onChange={(id) => setContactId(id)} label={t('records.contact.one')} clearable />
      </FieldRow>
      <FieldRow label={t('records.task.field.assignees')} htmlFor="task-assignees" error={errors['assigneeIds']}>
        <PeoplePicker id="task-assignees" label={t('records.task.field.assignees')} value={assigneeIds} onChange={setAssigneeIds} />
      </FieldRow>
      <FieldRow label={t('records.task.field.dueAt')} htmlFor="task-due" error={errors['dueAt']}>
        <DateTimeInput id="task-due" zone={prefs.timeZone} value={dueAt} onChange={setDueAt} />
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
      {asked.map((field) => (
        <NewField
          key={field.id}
          field={field}
          typed={typed}
          id={`task-${field.key}`}
          label={t('crm.add.requiredLabel', { label: field.name })}
          error={errors[`fields.${field.key}`]}
          onChange={(next) => setTyped((now) => ({ ...now, [field.key]: next }))}
        />
      ))}
      <DialogButtons busy={busy} disabled={missing} onCancel={onClose} label={t('tasks.add.save')} testId="add-task-save" />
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
  const [refused, setRefused] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!open) return;
    setName('');
    setDueOn('');
    setHidden(false);
    setErrors({});
    setRefused(null);
  }, [open]);

  const save = async () => {
    setBusy(true);
    setErrors({});
    setRefused(null);
    const input = { name: name.trim(), private: hidden, ...(dueOn ? { dueOn } : {}) };
    const created = await change({
      tool: 'projects.create',
      input,
      done: t('tasks.projects.added', { name: input.name }),
      after: () => api.cache.invalidate(...TASK_READS),
      onError: (error) => {
        const said = error.under(['name', 'dueOn']);
        setErrors(said.errors);
        setRefused(said.rest);
        return true;
      },
    });
    setBusy(false);
    if (created) onClose();
  };

  return (
    <FormDialog open={open} onClose={onClose} title={t('tasks.projects.addTitle')} testId="add-project" refused={refused} onSubmit={() => (name.trim() ? void save() : undefined)}>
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
