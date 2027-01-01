// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { useToolQuery } from '../../../api/api-context.tsx';
import { useApp } from '../../../app-context.tsx';
import { Named, obj, omit, str, TextField, type FormProps } from './fields.tsx';
import { DayField } from './day-field.tsx';
import { byName, WorkAppPlace } from './work-app-place.tsx';

function useConnections() {
  const read = useToolQuery('asana.connections.list', {}).data?.connections;
  return read?.filter((c) => c.status !== 'disconnected');
}

export function AsanaProjectForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const connections = useConnections();
  const write = (change: Record<string, unknown>, soon = false) => set({ input: { ...input, ...change } }, soon);
  const { team } = input;
  const teamless = omit(input, 'team');
  return (
    <WorkAppPlace app="asana" connections={connections} value={str(input['connectionId'])} readOnly={readOnly} onChange={(connectionId) => set({ input: { ...teamless, connectionId, template: '' } }, false)}>
      {(connection) => (
        <>
          <Named label={t('automation.panel.workApp.template')} value={str(input['template'])} items={byName(connection.templates)} readOnly={readOnly} onChange={(template) => write({ template: template ?? '' })} />
          {connection.teams.length > 0 || team !== undefined ? (
            <Named
              label={t('automation.panel.asana.team')}
              value={str(team)}
              items={byName(connection.teams)}
              none={t('automation.panel.asana.ownTeam')}
              readOnly={readOnly}
              onChange={(next) => set({ input: next === undefined ? teamless : { ...teamless, team: next } }, false)}
            />
          ) : null}
          <TextField label={t('automation.panel.workApp.projectName')} value={str(input['name'])} readOnly={readOnly} onChange={(name, soon) => write({ name }, soon)} />
          <DayField label={t('automation.panel.workApp.start')} hint={t('automation.panel.asana.startHint')} input={input} date="startDate" days="startInDays" readOnly={readOnly} onChange={(next, soon) => set({ input: next }, soon)} />
        </>
      )}
    </WorkAppPlace>
  );
}

export function AsanaTaskForm({ step, set, readOnly }: FormProps) {
  const { t } = useApp();
  const input = obj(step['input']);
  const connections = useConnections();
  const write = (change: Record<string, unknown>, soon = false) => set({ input: { ...input, ...change } }, soon);
  const writeOrLeaveOut = (key: string, value: string, soon: boolean) => {
    set({ input: value === '' ? omit(input, key) : { ...input, [key]: value } }, soon);
  };
  return (
    <WorkAppPlace app="asana" connections={connections} value={str(input['connectionId'])} readOnly={readOnly} onChange={(connectionId) => write({ connectionId, project: '' })}>
      {(connection) => (
        <>
          <Named label={t('automation.panel.workApp.project')} value={str(input['project'])} items={byName(connection.projects)} readOnly={readOnly} onChange={(project) => write({ project: project ?? '' })} />
          <TextField label={t('automation.panel.taskTitle')} value={str(input['title'])} readOnly={readOnly} onChange={(title, soon) => write({ title }, soon)} />
          <TextField label={t('automation.panel.workApp.notes')} value={str(input['notes'])} multiline readOnly={readOnly} onChange={(notes, soon) => writeOrLeaveOut('notes', notes, soon)} />
          <DayField label={t('automation.panel.workApp.due')} input={input} date="dueDate" days="dueInDays" optional readOnly={readOnly} onChange={(next, soon) => set({ input: next }, soon)} />
          <TextField label={t('automation.panel.asana.assignee')} hint={t('automation.panel.asana.assigneeHint')} value={str(input['assignee'])} readOnly={readOnly} onChange={(assignee, soon) => writeOrLeaveOut('assignee', assignee, soon)} />
        </>
      )}
    </WorkAppPlace>
  );
}
