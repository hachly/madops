// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Checkbox, Combobox, FieldRow, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Tag } from '@mados/ui';
import { useEffect, useId, useState } from 'react';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';

type Input = ToolInput<'linear.issues.create'>;
type Priority = NonNullable<Input['priority']>;
type Include = NonNullable<Input['include']>[number];

export interface LinearIssue {
  connectionId: string;
  team: string;
  title: string;
  description: string;
  priority: Priority | undefined;
  labels: string[];
  include: Include[];
  fields: string[];
}

const PRIORITIES = ['urgent', 'high', 'medium', 'low', 'none'] as const satisfies readonly Priority[];
const INCLUDES = ['message', 'notes'] as const satisfies readonly Include[];
const SAME = 'same';

const words = (value: unknown): string => (typeof value === 'string' ? value : '');
const list = (value: unknown): string[] => (Array.isArray(value) ? value.filter((one): one is string => typeof one === 'string') : []);

export function linearIssueOf(input: Readonly<Record<string, unknown>>): LinearIssue {
  return {
    connectionId: words(input['connectionId']),
    team: words(input['team']),
    title: words(input['title']),
    description: words(input['description']),
    priority: PRIORITIES.find((one) => one === input['priority']),
    labels: list(input['labels']),
    include: input['include'] === undefined ? ['message'] : INCLUDES.filter((one) => list(input['include']).includes(one)),
    fields: list(input['fields']),
  };
}

export function useLinearConnections(on = true) {
  const read = useToolQuery('linear.connections.list', on ? {} : null);
  return { ready: read.data !== undefined, connections: (read.data?.connections ?? []).filter((one) => one.status === 'connected') };
}

interface PartProps {
  issue: LinearIssue;
  onChange: (next: Partial<LinearIssue>) => void;
  readOnly?: boolean;
}

export function LinearIssuePlace({ issue, onChange, readOnly = false }: PartProps) {
  const { t } = useApp();
  const id = useId();
  const { ready, connections } = useLinearConnections();
  const connection = connections.find((one) => one.id === issue.connectionId);
  const only = connections.length === 1 ? connections[0] : undefined;
  const teams = connection?.teams ?? [];
  const pick = (next: (typeof connections)[number]) => onChange({ connectionId: next.id, team: next.teams.includes(issue.team) ? issue.team : next.teams.length === 1 ? (next.teams[0] ?? '') : '', labels: [] });
  const unset = issue.connectionId === '' && !readOnly ? only : undefined;
  useEffect(() => {
    if (unset) pick(unset);
  }, [unset?.id]);
  if (ready && connections.length === 0) return <Notice tone="info" title={t('shared.linear.noConnection')} data-testid="linear-no-connection" />;
  return (
    <>
      {connections.length > 1 || (ready && issue.connectionId !== '' && !connection) ? (
        <FieldRow label={t('shared.linear.workspace')} htmlFor={`${id}-workspace`}>
          <Select value={connection?.id ?? ''} disabled={readOnly} onValueChange={(chosen) => connections.filter((one) => one.id === chosen).forEach(pick)}>
            <SelectTrigger id={`${id}-workspace`} data-testid="linear-workspace">
              <SelectValue placeholder={t('automation.panel.choose')} />
            </SelectTrigger>
            <SelectContent>
              {connections.map((one) => (
                <SelectItem key={one.id} value={one.id}>
                  {one.workspaceName ?? one.workspace}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
      ) : null}
      {connection && teams.length === 0 ? (
        <Notice tone="info" title={t('shared.linear.noTeams')} data-testid="linear-no-teams" />
      ) : (
        <FieldRow label={t('shared.linear.team')} htmlFor={`${id}-team`}>
          <Select value={issue.team} disabled={readOnly || !connection} onValueChange={(team) => onChange({ team, labels: [] })}>
            <SelectTrigger id={`${id}-team`} data-testid="linear-team">
              <SelectValue placeholder={t('automation.panel.choose')} />
            </SelectTrigger>
            <SelectContent>
              {[...new Set([...teams, ...(issue.team === '' ? [] : [issue.team])])].map((team) => (
                <SelectItem key={team} value={team}>
                  {team}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </FieldRow>
      )}
    </>
  );
}

function Several({ id, value, options, loading, onOpen, onChange, readOnly, text, testId }: { id: string; value: readonly string[]; options: readonly { id: string; label: string }[] | undefined; loading: boolean; onOpen: () => void; onChange: (next: string[]) => void; readOnly: boolean; text: { label: string; placeholder: string; search: string; empty: string }; testId: string }) {
  const { t } = useApp();
  const named = (one: string) => options?.find((option) => option.id === one)?.label ?? (options ? t('shared.linear.gone', { name: one }) : one);
  return (
    <div className="flex flex-col gap-2" data-testid={testId}>
      {value.length > 0 ? (
        <div className="flex flex-wrap gap-1" aria-label={text.label}>
          {value.map((one) => (
            <Tag key={one} {...(readOnly ? {} : { onRemove: () => onChange(value.filter((other) => other !== one)), removeLabel: t('shared.linear.remove', { name: named(one) }) })}>
              {named(one)}
            </Tag>
          ))}
        </div>
      ) : null}
      {readOnly ? null : (
        <Combobox id={id} options={(options ?? []).filter((option) => !value.includes(option.id))} value={null} loading={loading} onOpen={onOpen} onValueChange={(picked) => (picked === null ? undefined : onChange([...value, picked]))} text={text} />
      )}
    </div>
  );
}

export function LinearIssueDetails({ issue, onChange, readOnly = false }: PartProps) {
  const { t } = useApp();
  const id = useId();
  const [labelsWanted, setLabelsWanted] = useState(false);
  const placed = issue.connectionId !== '' && issue.team !== '';
  const labels = useToolQuery('linear.labels.list', placed && (labelsWanted || issue.labels.length > 0) ? { connectionId: issue.connectionId, team: issue.team } : null);
  const fields = useToolQuery('custom-fields.list', { kind: 'ticket' });
  const ticketFields = fields.data?.fields.map((field) => ({ id: field.key, label: field.name }));
  return (
    <>
      <FieldRow label={t('shared.linear.priority')} htmlFor={`${id}-priority`}>
        <Select value={issue.priority ?? SAME} disabled={readOnly} onValueChange={(next) => onChange({ priority: PRIORITIES.find((one) => one === next) })}>
          <SelectTrigger id={`${id}-priority`} data-testid="linear-priority">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={SAME}>{t('shared.linear.priority.same')}</SelectItem>
            {PRIORITIES.map((one) => (
              <SelectItem key={one} value={one}>
                {t(`shared.linear.priority.${one}`)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </FieldRow>
      <FieldRow label={t('shared.linear.labels')} htmlFor={`${id}-labels`}>
        <Several
          id={`${id}-labels`}
          testId="linear-labels"
          value={issue.labels}
          options={labels.data?.labels.map((name) => ({ id: name, label: name }))}
          loading={placed && labels.loading}
          readOnly={readOnly || !placed}
          onOpen={() => setLabelsWanted(true)}
          onChange={(next) => onChange({ labels: next })}
          text={{ label: t('shared.linear.labels'), placeholder: t('shared.linear.addLabel'), search: t('shared.linear.findLabel'), empty: labels.error?.message ?? t('shared.linear.noLabels') }}
        />
      </FieldRow>
      <fieldset className="flex flex-col gap-3 py-2">
        <legend className="mb-2 text-small-medium text-text">{t('shared.linear.include')}</legend>
        {INCLUDES.map((one) => (
          <label key={one} className="flex items-center gap-2 text-body text-text">
            <Checkbox
              checked={issue.include.includes(one)}
              disabled={readOnly}
              onCheckedChange={(on) => onChange({ include: INCLUDES.filter((other) => (other === one ? on === true : issue.include.includes(other))) })}
              data-testid={`linear-include-${one}`}
            />
            {t(`shared.linear.include.${one}`)}
          </label>
        ))}
      </fieldset>
      {(ticketFields?.length ?? 0) > 0 || issue.fields.length > 0 ? (
        <FieldRow label={t('shared.linear.fields')} htmlFor={`${id}-fields`}>
          <Several
            id={`${id}-fields`}
            testId="linear-fields"
            value={issue.fields}
            options={ticketFields}
            loading={fields.loading}
            readOnly={readOnly}
            onOpen={() => undefined}
            onChange={(next) => onChange({ fields: next })}
            text={{ label: t('shared.linear.fields'), placeholder: t('shared.linear.addField'), search: t('shared.linear.findField'), empty: t('shared.linear.noFields') }}
          />
        </FieldRow>
      ) : null}
    </>
  );
}
