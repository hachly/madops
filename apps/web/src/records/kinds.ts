// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import type { MessageKey, Translate } from '../i18n/translator.ts';
import type { FactOf } from '../shared/fact-picker.tsx';
import { customRecordRoute, recordRoutes } from './routes.ts';
import type { Operator, RecordKindConfig, RecordRow, StandardField, StandardFieldType } from './types.ts';

const text = (row: Readonly<Record<string, unknown>>, key: string) => (typeof row[key] === 'string' ? row[key] : '');

const sharedFields = (owner: boolean): StandardField[] => [
  { key: 'tags', label: 'records.field.tags', type: 'tags', editable: false, defaultColumn: true, sortable: false },
  ...(owner ? [{ key: 'ownerId', label: 'records.field.owner', type: 'owner', editable: false, defaultColumn: false, sortable: false } as const] : []),
  { key: 'followerIds', label: 'records.field.followers', type: 'followers', editable: false, defaultColumn: false, sortable: false },
  { key: 'createdAt', label: 'records.field.createdAt', type: 'created', editable: false, defaultColumn: true, sortable: true },
];

function fact(key: string, label: MessageKey, of: FactOf, words: string): StandardField {
  return { key, label, type: 'fact', fact: { of, words }, editable: false, defaultColumn: false, sortable: false, column: false };
}

export const contactKind: RecordKindConfig = {
  kind: 'contact',
  module: 'contacts',
  route: recordRoutes.contact,
  words: {
    one: 'records.contact.one',
    many: 'records.contact.many',
    empty: 'records.contact.empty',
    details: 'records.contact.details',
  },
  tools: {
    list: 'contacts.list',
    get: 'contacts.get',
    update: 'contacts.update',
    delete: 'contacts.delete',
    layout: { get: 'contacts.layout.get', set: 'contacts.layout.set' },
    create: 'contacts.create',
    restore: 'contacts.restore',
    export: { start: 'contacts.export.start', get: 'contacts.export.get' },
    duplicates: { list: 'contacts.duplicates.list', dismiss: 'contacts.duplicates.dismiss', preview: 'contacts.merge.preview', apply: 'contacts.merge.apply', many: 'contacts.merge.many' },
  },
  rowsKey: 'contacts',
  standardFields: [
    { key: 'firstName', label: 'records.contact.field.firstName', type: 'text', editable: true, defaultColumn: false, sortable: true },
    { key: 'lastName', label: 'records.contact.field.lastName', type: 'text', editable: true, defaultColumn: false, sortable: true },
    { key: 'email', label: 'records.contact.field.email', type: 'email', editable: true, defaultColumn: true, sortable: true },
    { key: 'phone', label: 'records.contact.field.phone', type: 'phone', editable: true, defaultColumn: true, sortable: true },
    {
      key: 'emailStatus',
      label: 'records.contact.field.emailStatus',
      type: 'choice',
      options: [
        { value: 'deliverable', label: 'crm.emailStatus.deliverable' },
        { value: 'undeliverable', label: 'crm.emailStatus.undeliverable' },
        { value: 'risky', label: 'crm.emailStatus.risky' },
        { value: 'unknown', label: 'crm.emailStatus.unknown' },
      ],
      editable: false,
      defaultColumn: false,
      sortable: true,
    },
    {
      key: 'type',
      label: 'records.contact.field.type',
      type: 'choice',
      options: [
        { value: 'lead', label: 'records.contact.type.lead' },
        { value: 'customer', label: 'records.contact.type.customer' },
      ],
      editable: true,
      defaultColumn: true,
      sortable: true,
    },
    { key: 'city', label: 'records.contact.field.city', type: 'text', editable: true, defaultColumn: true, sortable: true },
    { key: 'companyName', label: 'records.contact.field.companyName', type: 'text', editable: true, defaultColumn: false, sortable: true },
    { key: 'lastActivityAt', label: 'records.contact.field.lastActivity', type: 'created', editable: false, defaultColumn: true, sortable: true },
    { key: 'lastVisitAt', label: 'records.contact.field.lastVisit', type: 'created', editable: false, defaultColumn: false, sortable: true, asked: true },
    { key: 'nextVisitAt', label: 'records.contact.field.nextVisit', type: 'created', editable: false, defaultColumn: false, sortable: true, asked: true },
    { key: 'engagementScore', label: 'records.contact.field.engagementScore', type: 'number', editable: false, defaultColumn: false, sortable: true },
    { key: 'dateOfBirth', label: 'records.contact.field.dateOfBirth', type: 'date', editable: true, defaultColumn: false, sortable: true },
    { key: 'source', label: 'records.contact.field.source', type: 'text', editable: true, defaultColumn: false, sortable: true },
    { key: 'timeZone', label: 'records.contact.field.timeZone', type: 'text', editable: false, defaultColumn: false, sortable: true },
    fact('boughtItems', 'records.contact.field.bought', 'bought', 'bought'),
    fact('filledForms', 'records.contact.field.forms', 'form', 'forms'),
    fact('sentCampaigns', 'records.contact.field.campaignSent', 'campaign', 'sent'),
    fact('openedCampaigns', 'records.contact.field.campaignOpened', 'campaign', 'opened'),
    fact('clickedCampaigns', 'records.contact.field.campaignClicked', 'campaign', 'clicked'),
    ...sharedFields(true),
  ],
  nameField: 'firstName',
  identifiedBy: ['firstName', 'lastName', 'email', 'phone'],
  name: (row) =>
    [text(row, 'firstName'), text(row, 'lastName')].filter(Boolean).join(' ') || text(row, 'email') || displayPhone(text(row, 'phone')) || channelUsername(row),
  about: (row) => [displayPhone(text(row, 'phone')), text(row, 'email'), street(row)].filter((part) => part !== '' && part !== contactKind.name(row)).slice(0, 2).join(' · '),
  nameFields: (row) => [['firstName', 'lastName'], ['email'], ['phone']].find((keys) => keys.some((key) => text(row, key))) ?? [],
  headerFields: ['email', 'phone', 'city'],
};

function channelUsername(row: Readonly<Record<string, unknown>>): string {
  const handles = Array.isArray(row['handles']) ? (row['handles'] as { username?: string }[]) : [];
  return handles.find((h) => h.username)?.username ?? '';
}

function street(row: RecordRow): string {
  const { lines, city } = (row['address'] ?? {}) as { lines?: string[]; city?: string | null };
  return [lines?.[0], city].filter(Boolean).join(', ');
}

export const companyKind: RecordKindConfig = {
  kind: 'company',
  module: 'companies',
  route: recordRoutes.company,
  words: {
    one: 'records.company.one',
    many: 'records.company.many',
    empty: 'records.company.empty',
    details: 'records.company.details',
  },
  tools: {
    list: 'companies.list',
    get: 'companies.get',
    update: 'companies.update',
    delete: 'companies.delete',
    create: 'companies.create',
    restore: 'companies.restore',
    export: { start: 'companies.export.start', get: 'companies.export.get' },
    duplicates: { list: 'companies.duplicates.list', dismiss: 'companies.duplicates.dismiss', preview: 'companies.merge.preview', apply: 'companies.merge.apply' },
  },
  rowsKey: 'companies',
  standardFields: [
    { key: 'name', label: 'records.field.name', type: 'text', editable: true, defaultColumn: false, sortable: true },
    { key: 'domain', label: 'records.company.field.domain', type: 'text', editable: true, defaultColumn: true, sortable: true },
    { key: 'phone', label: 'records.contact.field.phone', type: 'phone', editable: true, defaultColumn: true, sortable: true },
    { key: 'email', label: 'records.contact.field.email', type: 'email', editable: true, defaultColumn: false, sortable: true },
    { key: 'city', label: 'records.contact.field.city', type: 'text', editable: true, defaultColumn: true, sortable: true },
    { key: 'taxNumber', label: 'records.company.field.taxNumber', type: 'text', editable: true, defaultColumn: false, sortable: true },
    ...sharedFields(true),
  ],
  nameField: 'name',
  name: (row) => text(row, 'name'),
  headerFields: ['domain', 'phone', 'city'],
};

export interface CustomObject {
  id: string;
  kind: string;
  key: string;
  singular: string;
  plural: string;
  icon: string | null;
  nameFieldKey: string;
  rightsModule: string;
  fields: { id: string; key: string; name: string; type: string; folderId: string; required: boolean; options: string[]; unique: boolean }[];
  folders: { id: string; name: string }[];
  linkLabelIds: string[];
  deletedAt: string | null;
}

export function customObjectKind(object: CustomObject): RecordKindConfig {
  return {
    kind: object.kind,
    module: 'objects',
    route: customRecordRoute,
    words: {
      one: 'records.object.one',
      many: 'records.object.many',
      empty: 'records.object.empty',
      details: 'records.object.details',
    },
    names: { one: object.singular, many: object.plural },
    tools: {
      list: 'custom-objects.records.list',
      get: 'custom-objects.records.get',
      update: 'custom-objects.records.update',
      delete: 'custom-objects.records.delete',
      create: 'custom-objects.records.create',
      restore: 'custom-objects.records.restore',
    },
    scope: { objectId: object.id },
    defaultColumns: [...object.fields.filter((f) => f.key !== object.nameFieldKey).slice(0, 5).map((f) => f.key), 'tags', 'createdAt'],
    rowsKey: 'records',
    standardFields: sharedFields(true),
    nameField: object.nameFieldKey,
    name: (row) => text(row, 'name'),
    headerFields: [],
  };
}

export interface PipelineRef {
  id: string;
  name: string;
  stages: { id: string; name: string }[];
}

export const OPPORTUNITY_STATUSES = ['open', 'won', 'lost', 'abandoned'] as const;
export type OpportunityStatus = (typeof OPPORTUNITY_STATUSES)[number];

export function opportunityKind(pipelines: readonly PipelineRef[]): RecordKindConfig {
  const several = pipelines.length > 1;
  return {
    kind: 'opportunity',
    module: 'opportunities',
    route: recordRoutes.opportunity,
    words: {
      one: 'records.opportunity.one',
      many: 'records.opportunity.many',
      empty: 'records.opportunity.empty',
      details: 'records.opportunity.details',
    },
    tools: { list: 'opportunities.list', get: 'opportunities.get', update: 'opportunities.update', delete: 'opportunities.delete', restore: 'opportunities.restore', export: { start: 'opportunities.export.start', get: 'opportunities.export.get', linked: 'linked.contact.' } },
    rowsKey: 'opportunities',
    standardFields: [
      { key: 'name', label: 'records.field.name', type: 'text', editable: true, defaultColumn: false, sortable: true },
      {
        key: 'stageId',
        label: 'records.opportunity.field.stage',
        type: 'choice',
        options: pipelines.flatMap((p) => p.stages.map((s) => ({ value: s.id, label: { text: several ? `${p.name} · ${s.name}` : s.name } }))),
        editable: false,
        defaultColumn: true,
        sortable: true,
        bulk: true,
      },
      {
        key: 'status',
        label: 'records.opportunity.field.status',
        type: 'choice',
        options: OPPORTUNITY_STATUSES.map((value) => ({ value, label: `records.opportunity.status.${value}` as const })),
        editable: false,
        defaultColumn: true,
        sortable: true,
        bulk: true,
      },
      { key: 'value', label: 'records.opportunity.field.value', type: 'money', editable: true, defaultColumn: true, sortable: true, bulk: true },
      { key: 'expectedCloseDate', label: 'records.opportunity.field.expectedCloseDate', type: 'date', editable: true, defaultColumn: true, sortable: true, bulk: true },
      { key: 'closedOn', label: 'records.opportunity.field.closedOn', type: 'date', editable: false, defaultColumn: false, sortable: true },
      { key: 'lostReason', label: 'records.opportunity.field.lostReason', type: 'text', editable: false, defaultColumn: false, sortable: true },
      { key: 'source', label: 'records.opportunity.field.source', type: 'text', editable: true, defaultColumn: false, sortable: true, bulk: true },
      { key: 'probability', label: 'records.opportunity.field.probability', type: 'number', editable: true, defaultColumn: false, sortable: true },
      { key: 'stageEnteredAt', label: 'records.opportunity.field.stageEnteredAt', type: 'datetime', editable: false, defaultColumn: false, sortable: true },
      { key: 'statusChangedAt', label: 'records.opportunity.field.statusChangedAt', type: 'datetime', editable: false, defaultColumn: false, sortable: true },
      { key: 'updatedAt', label: 'records.opportunity.field.updatedAt', type: 'datetime', editable: false, defaultColumn: false, sortable: true },
      { key: 'closeDateSlips', label: 'records.opportunity.field.closeDateSlips', type: 'number', editable: false, defaultColumn: false, sortable: true },
      { key: 'closeDateSlipDays', label: 'records.opportunity.field.closeDateSlipDays', type: 'number', editable: false, defaultColumn: false, sortable: true },
      { key: 'forecastProbability', label: 'records.opportunity.field.forecastProbability', type: 'number', editable: false, defaultColumn: false, sortable: true },
      { key: 'daysSinceStageChange', label: 'records.opportunity.field.daysSinceStageChange', type: 'number', editable: false, defaultColumn: false, sortable: true },
      { key: 'daysSinceStatusChange', label: 'records.opportunity.field.daysSinceStatusChange', type: 'number', editable: false, defaultColumn: false, sortable: true },
      { key: 'daysSinceUpdate', label: 'records.opportunity.field.daysSinceUpdate', type: 'number', editable: false, defaultColumn: false, sortable: true },
      {
        key: 'pipelineId',
        label: 'records.opportunity.field.pipeline',
        type: 'choice',
        options: pipelines.map((p) => ({ value: p.id, label: { text: p.name } })),
        editable: false,
        defaultColumn: several,
        sortable: false,
      },
      ...sharedFields(true),
    ],
    nameField: 'name',
    name: (row) => text(row, 'name'),
    headerFields: ['value'],
    timelineTold: ['stageId', 'pipelineId', 'status', 'closedOn', 'lostReason', 'amountMicros', 'currency'],
    sharedTools: 'opportunities',
    relatedShownElsewhere: ['contact', 'booking'],
  };
}

export const TASK_PRIORITIES = ['low', 'normal', 'high', 'urgent'] as const;

export function taskKind(statuses: readonly string[], projects: readonly { id: string; name: string }[]): RecordKindConfig {
  return {
    kind: 'task',
    module: 'tasks',
    route: recordRoutes.task,
    words: {
      one: 'records.task.one',
      many: 'records.task.many',
      empty: 'records.task.empty',
      details: 'records.task.details',
    },
    tools: { list: 'tasks.list', get: 'tasks.get', update: 'tasks.update', delete: 'tasks.delete' },
    rowsKey: 'tasks',
    standardFields: [
      { key: 'title', label: 'records.task.field.title', type: 'text', editable: true, defaultColumn: false, sortable: true },
      { key: 'description', label: 'records.task.field.description', type: 'long-text', editable: true, defaultColumn: false, sortable: false, filter: false },
      { key: 'recordIds', label: 'records.task.field.about', type: 'records', editable: false, defaultColumn: true, sortable: false, filter: false },
      { key: 'dueAt', label: 'records.task.field.dueAt', type: 'datetime', editable: true, defaultColumn: true, sortable: true, bulk: true },
      {
        key: 'priority',
        label: 'records.task.field.priority',
        type: 'choice',
        options: TASK_PRIORITIES.map((value) => ({ value, label: `records.task.priority.${value}` as const })),
        editable: true,
        defaultColumn: true,
        sortable: true,
        bulk: true,
      },
      {
        key: 'status',
        label: 'records.task.field.status',
        type: 'choice',
        options: statuses.map((name) => ({ value: name, label: { text: name } })),
        editable: false,
        defaultColumn: false,
        sortable: false,
        column: false,
      },
      { key: 'assigneeIds', label: 'records.task.field.assignees', type: 'assignees', editable: true, defaultColumn: true, sortable: false, bulk: true },
      {
        key: 'projectId',
        label: 'records.task.field.project',
        type: 'choice',
        options: projects.map((p) => ({ value: p.id, label: { text: p.name } })),
        editable: true,
        defaultColumn: true,
        sortable: false,
      },
      { key: 'done', label: 'records.task.field.done', type: 'boolean', editable: false, defaultColumn: false, sortable: true },
      { key: 'overdue', label: 'records.task.field.overdue', type: 'boolean', editable: false, defaultColumn: false, sortable: false },
      ...sharedFields(false),
    ],
    nameField: 'title',
    name: (row) => text(row, 'title'),
    headerFields: ['dueAt', 'assigneeIds'],
    hasOwner: false,
  };
}

export const projectKind: RecordKindConfig = {
  kind: 'project',
  module: 'tasks',
  route: recordRoutes.project,
  words: {
    one: 'records.project.one',
    many: 'records.project.many',
    empty: 'records.project.empty',
    details: 'records.project.details',
  },
  tools: { list: 'projects.list', get: 'projects.get', update: 'projects.update', delete: 'projects.delete' },
  rowsKey: 'projects',
  standardFields: [
    { key: 'name', label: 'records.field.name', type: 'text', editable: true, defaultColumn: false, sortable: true },
    { key: 'description', label: 'records.task.field.description', type: 'long-text', editable: true, defaultColumn: false, sortable: false, filter: false },
    { key: 'startOn', label: 'records.project.field.startOn', type: 'date', editable: true, defaultColumn: true, sortable: true },
    { key: 'dueOn', label: 'records.project.field.dueOn', type: 'date', editable: true, defaultColumn: true, sortable: true },
    { key: 'private', label: 'records.project.field.private', type: 'boolean', editable: false, defaultColumn: true, sortable: false },
    ...sharedFields(true),
  ],
  nameField: 'name',
  name: (row) => text(row, 'name'),
  headerFields: ['dueOn'],
};

const TEXT_OPS: readonly Operator[] = ['is', 'is_not', 'contains', 'starts_with', 'empty', 'not_empty'];
const NUMBER_OPS: readonly Operator[] = ['is', 'is_not', 'more_than', 'less_than', 'between', 'empty', 'not_empty'];
const DATE_OPS: readonly Operator[] = ['is', 'before', 'after', 'between', 'in_last_days', 'in_next_days', 'more_than_days_ago', 'overdue', 'empty', 'not_empty'];
const BOOLEAN_OPS: readonly Operator[] = ['is', 'is_not', 'empty', 'not_empty'];
const ID_OPS: readonly Operator[] = ['is', 'is_not', 'empty', 'not_empty'];

export function standardOperators(type: StandardFieldType): readonly Operator[] {
  switch (type) {
    case 'owner':
    case 'assignees':
    case 'followers':
    case 'choice':
    case 'fact':
      return ID_OPS;
    case 'created':
    case 'date':
    case 'datetime':
      return DATE_OPS;
    case 'money':
    case 'number':
      return NUMBER_OPS;
    case 'boolean':
      return BOOLEAN_OPS;
    default:
      return TEXT_OPS;
  }
}

export function customOperators(type: string): readonly Operator[] {
  switch (type) {
    case 'number':
    case 'money':
    case 'calculated':
      return NUMBER_OPS;
    case 'date':
    case 'datetime':
      return DATE_OPS;
    case 'checkbox':
      return BOOLEAN_OPS;
    default:
      return TEXT_OPS;
  }
}

export function needsValue(op: Operator): boolean {
  return op !== 'empty' && op !== 'not_empty' && op !== 'overdue';
}

export function kindWord(t: Translate, kind: RecordKindConfig, word: keyof RecordKindConfig['words']): string {
  if ((word === 'one' || word === 'many') && kind.names) return kind.names[word];
  return t(kind.words[word]);
}

export function kindWordFor(t: Translate, kind: RecordKindConfig, count: number): string {
  return kind.names ? kind.names[count === 1 ? 'one' : 'many'] : t(kind.words.many, { count });
}

type SharedRecordTool = 'records.tags.add' | 'records.tags.remove' | 'records.owner.set' | 'records.followers.add' | 'records.followers.remove' | 'records.bulk.start' | 'records.bulk.preview' | 'records.bulk.get' | 'records.bulk.cancel';

export function sharedTool<N extends SharedRecordTool>(kind: Pick<RecordKindConfig, 'sharedTools'> | undefined, name: N): N {
  return (kind?.sharedTools ? name.replace(/^records\./, `${kind.sharedTools}.`) : name) as N;
}
