// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Notice } from '@mados/ui';
import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import { Named, obj, omit, str, TextField, type FormProps } from './fields.tsx';
import { DayField } from './day-field.tsx';
import { byName, WorkAppPlace } from './work-app-place.tsx';

function useBasecampStep({ step, set }: FormProps) {
  const input = obj(step['input']);
  const connections = useToolQuery('basecamp.connections.list', {}).data?.connections.filter((c) => c.status !== 'disconnected');
  return {
    input,
    connections,
    write: (change: Record<string, unknown>, soon = false) => set({ input: { ...input, ...change } }, soon),
    writeOrLeaveOut: (key: string, value: string, soon: boolean) => set({ input: value === '' ? omit(input, key) : { ...input, [key]: value } }, soon),
  };
}

export function BasecampProjectForm(props: FormProps) {
  const { set, readOnly } = props;
  const { t } = useApp();
  const { input, connections, write, writeOrLeaveOut } = useBasecampStep(props);
  return (
    <WorkAppPlace app="basecamp" connections={connections} value={str(input['connectionId'])} readOnly={readOnly} onChange={(connectionId) => write({ connectionId, template: '' })}>
      {(connection) => (
        <>
          <Named label={t('automation.panel.workApp.template')} value={str(input['template'])} items={byName(connection.templates)} readOnly={readOnly} onChange={(template) => write({ template: template ?? '' })} />
          <TextField label={t('automation.panel.workApp.projectName')} value={str(input['name'])} readOnly={readOnly} onChange={(name, soon) => write({ name }, soon)} />
          <TextField label={t('automation.panel.basecamp.description')} value={str(input['description'])} multiline readOnly={readOnly} onChange={(description, soon) => writeOrLeaveOut('description', description, soon)} />
          <DayField label={t('automation.panel.workApp.start')} hint={t('automation.panel.basecamp.startHint')} input={input} date="startDate" days="startInDays" readOnly={readOnly} onChange={(next, soon) => set({ input: next }, soon)} />
        </>
      )}
    </WorkAppPlace>
  );
}

export function BasecampTodoForm(props: FormProps) {
  const { set, readOnly } = props;
  const { t } = useApp();
  const { input, connections, write, writeOrLeaveOut } = useBasecampStep(props);
  const [connectionId, project] = [str(input['connectionId']), str(input['project'])];
  const read = useToolQuery('basecamp.lists.list', connectionId && project ? { connectionId, project } : null);
  const lists = read.data?.lists;
  return (
    <WorkAppPlace app="basecamp" connections={connections} value={connectionId} readOnly={readOnly} onChange={(next) => write({ connectionId: next, project: '', list: '' })}>
      {(connection) => (
        <>
          <Named label={t('automation.panel.workApp.project')} value={project} items={byName(connection.projects)} readOnly={readOnly} onChange={(next) => write({ project: next ?? '', list: '' })} />
          {read.error ? <Notice tone="danger" title={read.error.message} /> : null}
          {lists?.length === 0 ? <Notice tone="warning" title={t('automation.panel.basecamp.noLists')} /> : null}
          {lists && lists.length > 0 ? <Named label={t('automation.panel.basecamp.list')} value={str(input['list'])} items={lists} readOnly={readOnly} onChange={(list) => write({ list: list ?? '' })} /> : null}
          <TextField label={t('automation.panel.basecamp.title')} value={str(input['title'])} readOnly={readOnly} onChange={(title, soon) => write({ title }, soon)} />
          <TextField label={t('automation.panel.workApp.notes')} value={str(input['notes'])} multiline readOnly={readOnly} onChange={(notes, soon) => writeOrLeaveOut('notes', notes, soon)} />
          <DayField label={t('automation.panel.workApp.due')} input={input} date="dueDate" days="dueInDays" optional readOnly={readOnly} onChange={(next, soon) => set({ input: next }, soon)} />
        </>
      )}
    </WorkAppPlace>
  );
}
