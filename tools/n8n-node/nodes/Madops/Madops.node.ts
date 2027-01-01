// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createHash } from 'node:crypto';
import {
  NodeConnectionTypes,
  NodeOperationError,
  UserError,
  type IDataObject,
  type IDisplayOptions,
  type IExecuteFunctions,
  type ILoadOptionsFunctions,
  type INodeExecutionData,
  type INodeListSearchResult,
  type INodeProperties,
  type INodePropertyOptions,
  type INodeType,
  type INodeTypeDescription,
} from 'n8n-workflow';
import { CREDENTIAL, MadopsError, callTool, choices, everyPage, nodeErrorOf, operationIdFor, subAccountChoices, subAccountOf, type CallOptions } from './api.ts';

type Param = (name: string, fallback?: unknown) => unknown;

interface Operation {
  tool: string;
  changes: boolean;
  input: (p: Param, zone: string) => IDataObject;
  list?: string;
  gone?: true;
}

const text = (value: unknown): string => (typeof value === 'string' ? value.trim() : typeof value === 'number' || typeof value === 'boolean' ? String(value) : '');

const words = (value: unknown): string => (typeof value === 'string' ? value : text(value));

const without = (fields: IDataObject, ...names: string[]): IDataObject => Object.fromEntries(Object.entries(fields).filter(([key]) => !names.includes(key)));

const listOf = (value: unknown): string[] => (Array.isArray(value) ? value.map(text) : text(value).split(',')).map((v) => v.trim()).filter(Boolean);

const sentences = (...parts: (string | null | undefined)[]): string => parts.filter(Boolean).map((part) => `${part}`.replace(/[^.!?]$/, '$&.')).join(' ');

function jsonOf(value: string): unknown {
  try {
    return JSON.parse(value);
  } catch {
    return null;
  }
}

function objectOf(value: unknown, name: string): IDataObject {
  if (value === undefined || value === null || value === '') return {};
  const parsed: unknown = typeof value === 'string' ? jsonOf(value) : value;
  if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) throw new UserError(`${name} must be a JSON object, such as {"key": "value"}`);
  return parsed as IDataObject;
}

function dateText(value: unknown): string {
  if (value instanceof Date) return value.toISOString();
  if (value !== null && typeof value === 'object' && 'toISO' in value && typeof value.toISO === 'function') {
    const iso: unknown = (value.toISO as () => unknown).call(value);
    return typeof iso === 'string' ? iso : '';
  }
  return text(value);
}

function dayIn(value: unknown, zone: string): string {
  const given = dateText(value).replace(' ', 'T');
  if (!given.includes('T') || !/(?:[zZ]|[+-]\d\d:?\d\d)$/.test(given)) return given.slice(0, 10);
  const date = new Date(given);
  if (Number.isNaN(date.getTime())) throw new UserError(`"${given}" is not a date`);
  return new Intl.DateTimeFormat('en-CA', { timeZone: zone, year: 'numeric', month: '2-digit', day: '2-digit' }).format(date);
}

function offsetIn(zone: string, at: number): number {
  const parts = new Intl.DateTimeFormat('en-US', { timeZone: zone, hourCycle: 'h23', year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric' }).formatToParts(new Date(at));
  const part = (type: string): number => Number(parts.find((p) => p.type === type)?.value ?? 0);
  return Date.UTC(part('year'), part('month') - 1, part('day'), part('hour'), part('minute'), part('second')) - Math.floor(at / 1000) * 1000;
}

function instant(value: unknown, zone: string): string {
  const given = dateText(value).replace(' ', 'T');
  if (/(?:[zZ]|[+-]\d\d:?\d\d)$/.test(given)) {
    const date = new Date(given);
    if (Number.isNaN(date.getTime())) throw new UserError(`"${given}" is not a date and time`);
    return date.toISOString();
  }
  const wall = new Date(`${given.includes('T') ? given : `${given}T00:00:00`}Z`).getTime();
  if (Number.isNaN(wall)) throw new UserError(`"${given}" is not a date and time`);
  const first = wall - offsetIn(zone, wall);
  return new Date(wall - offsetIn(zone, first)).toISOString();
}

function given(fields: IDataObject): IDataObject {
  return Object.fromEntries(Object.entries(fields).filter(([, v]) => v !== undefined && v !== ''));
}

const listIn = (more: IDataObject, name: string): string[] | undefined => (more[name] === undefined ? undefined : listOf(more[name]));

function phoneFilter(value: string): IDataObject {
  const digits = value.replace(/\D/g, '');
  if (value.trim().startsWith('+')) return { field: 'phone', op: 'is', value: `+${digits}` };
  return { field: 'phone', op: 'contains', value: digits.replace(/^0+/, '') };
}

const SEARCHED = ['firstName', 'lastName', 'email', 'phone', 'companyName'];

const holding = (fields: string[], typed: string): IDataObject[] =>
  typed.split(/\s+/).filter(Boolean).map((word) => (fields.length === 1 ? { field: fields[0], op: 'contains', value: word } : { any: fields.map((field) => ({ field, op: 'contains', value: word })) }));

const allOf = (conditions: IDataObject[]): IDataObject | undefined => (conditions.length > 1 ? { all: conditions } : conditions[0]);

const isIn = (more: IDataObject, field: string): IDataObject[] => (text(more[field]) ? [{ field, op: 'is', value: text(more[field]) }] : []);

const howMany = (p: Param, most: number): number => (p('returnAll', false) === true ? most : Number(p('limit', 50)));

function contactFields(p: Param, collection: string, zone: string): IDataObject {
  const more = (p(collection, {}) ?? {}) as IDataObject;
  return given({
    firstName: text(p('firstName', '')) || text(more['firstName']),
    lastName: text(p('lastName', '')) || text(more['lastName']),
    email: text(p('email', '')) || text(more['email']),
    phone: text(p('phone', '')) || text(more['phone']),
    companyName: text(more['companyName']),
    city: text(more['city']),
    type: text(more['type']),
    source: text(more['source']),
    timeZone: text(more['timeZone']),
    dateOfBirth: dayIn(more['dateOfBirth'], zone),
    ownerId: text(more['ownerId']),
    tags: listIn(more, 'tags'),
    fields: more['customFields'] === undefined ? undefined : objectOf(more['customFields'], 'Custom Fields'),
  });
}

function opportunityFields(more: IDataObject, zone: string): IDataObject {
  return given({
    name: text(more['name']),
    value: more['value'] === undefined || more['value'] === '' ? undefined : { amount: Number(more['value']) },
    status: text(more['status']),
    lostReason: text(more['lostReason']),
    ownerId: text(more['ownerId']),
    contactId: text(more['contactId']),
    source: text(more['source']),
    expectedCloseDate: dayIn(more['expectedCloseDate'], zone),
    tags: listIn(more, 'tags'),
    fields: more['customFields'] === undefined ? undefined : objectOf(more['customFields'], 'Custom Fields'),
  });
}

function taskFields(more: IDataObject, zone: string): IDataObject {
  return given({
    title: text(more['title']),
    description: text(more['description']),
    dueAt: more['dueAt'] ? instant(more['dueAt'], zone) : undefined,
    priority: text(more['priority']),
    assigneeIds: listIn(more, 'assigneeIds'),
    recordIds: listIn(more, 'recordIds'),
  });
}

const OPERATIONS: Record<string, Operation> = {
  'contact.create': { tool: 'contacts.create', changes: true, input: (p, zone) => contactFields(p, 'additionalFields', zone) },
  'contact.upsert': { tool: 'contacts.upsert', changes: true, input: (p, zone) => without(contactFields(p, 'additionalFields', zone), 'ownerId') },
  'contact.update': {
    tool: 'contacts.update',
    changes: true,
    input: (p, zone) => ({ id: text(p('contactId')), ...without(contactFields(p, 'updateFields', zone), 'ownerId', 'tags') }),
  },
  'contact.get': { tool: 'contacts.get', changes: false, input: (p) => ({ id: text(p('contactId')) }) },
  'contact.find': {
    tool: 'contacts.list',
    changes: false,
    list: 'contacts',
    input: (p) => ({ filter: text(p('findBy')) === 'phone' ? phoneFilter(text(p('value'))) : { field: 'email', op: 'is', value: text(p('value')) }, limit: Number(p('limit', 10)) }),
  },
  'contact.getAll': {
    tool: 'contacts.list',
    changes: false,
    list: 'contacts',
    input: (p) => {
      const more = (p('filters', {}) ?? {}) as IDataObject;
      const tags = listOf(more['tags']).map((value) => ({ field: 'tags', op: 'is', value }));
      return given({ filter: allOf([...holding(SEARCHED, text(more['search'])), ...tags, ...isIn(more, 'type'), ...isIn(more, 'ownerId')]), limit: howMany(p, 500) });
    },
  },
  'contact.delete': { tool: 'contacts.delete', changes: true, gone: true, input: (p) => ({ id: text(p('contactId')) }) },
  'contact.addTag': { tool: 'records.tags.add', changes: true, input: (p) => ({ recordId: text(p('contactId')), tags: listOf(p('tags')) }) },
  'contact.removeTag': { tool: 'records.tags.remove', changes: true, input: (p) => ({ recordId: text(p('contactId')), tags: listOf(p('tags')) }) },

  'opportunity.create': {
    tool: 'opportunities.create',
    changes: true,
    input: (p, zone) => ({
      ...opportunityFields((p('additionalFields', {}) ?? {}) as IDataObject, zone),
      name: text(p('name')),
      pipelineId: text(p('pipelineId')),
      stageId: text(p('stageId')),
      contactId: text(p('contactId')),
    }),
  },
  'opportunity.update': {
    tool: 'opportunities.update',
    changes: true,
    input: (p, zone) => ({ id: text(p('opportunityId')), ...without(opportunityFields((p('updateFields', {}) ?? {}) as IDataObject, zone), 'status', 'lostReason', 'tags') }),
  },
  'opportunity.move': {
    tool: 'opportunities.move',
    changes: true,
    input: (p) => ({ id: text(p('opportunityId')), pipelineId: text(p('pipelineId')), stageId: text(p('stageId')) }),
  },
  'opportunity.setStatus': {
    tool: 'opportunities.status.set',
    changes: true,
    input: (p) => given({ id: text(p('opportunityId')), status: text(p('status')), lostReason: text(p('lostReason', '')) }),
  },
  'opportunity.get': { tool: 'opportunities.get', changes: false, input: (p) => ({ id: text(p('opportunityId')) }) },
  'opportunity.getAll': {
    tool: 'opportunities.list',
    changes: false,
    list: 'opportunities',
    input: (p) => {
      const more = (p('filters', {}) ?? {}) as IDataObject;
      return given({
        filter: allOf([...holding(['name'], text(more['search'])), ...isIn(more, 'pipelineId'), ...isIn(more, 'status'), ...isIn(more, 'contactId'), ...isIn(more, 'ownerId')]),
        limit: howMany(p, 500),
      });
    },
  },
  'opportunity.delete': { tool: 'opportunities.delete', changes: true, gone: true, input: (p) => ({ id: text(p('opportunityId')) }) },

  'message.sendText': {
    tool: 'conversations.send',
    changes: true,
    input: (p) => ({ contactId: text(p('contactId')), channel: 'sms', body: words(p('message')) }),
  },
  'message.sendEmail': {
    tool: 'conversations.send',
    changes: true,
    input: (p) => {
      const more = (p('additionalFields', {}) ?? {}) as IDataObject;
      return given({
        contactId: text(p('contactId')),
        channel: 'email',
        subject: text(p('subject')),
        body: words(p('message')),
        html: text(more['html']),
        fromName: text(more['fromName']),
        replyTo: text(more['replyTo']),
      });
    },
  },

  'note.create': { tool: 'records.notes.create', changes: true, input: (p) => ({ recordIds: [text(p('recordId'))], body: words(p('body')) }) },

  'task.create': {
    tool: 'tasks.create',
    changes: true,
    input: (p, zone) => ({ ...taskFields((p('additionalFields', {}) ?? {}) as IDataObject, zone), title: text(p('title')) }),
  },
  'task.update': { tool: 'tasks.update', changes: true, input: (p, zone) => ({ id: text(p('taskId')), ...taskFields((p('updateFields', {}) ?? {}) as IDataObject, zone) }) },
  'task.complete': { tool: 'tasks.complete', changes: true, input: (p) => ({ id: text(p('taskId')) }) },
  'task.get': { tool: 'tasks.get', changes: false, input: (p) => ({ id: text(p('taskId')) }) },
  'task.getAll': {
    tool: 'tasks.list',
    changes: false,
    list: 'tasks',
    input: (p, zone) => {
      const more = (p('filters', {}) ?? {}) as IDataObject;
      const done = text(more['show']) || 'open';
      return given({
        assigneeId: text(more['assigneeId']),
        dueFrom: more['dueFrom'] ? instant(more['dueFrom'], zone) : undefined,
        dueTo: more['dueTo'] ? instant(more['dueTo'], zone) : undefined,
        filter: allOf([...holding(['title'], text(more['search'])), ...(done === 'all' ? [] : [{ field: 'done', op: 'is', value: done === 'done' }])]),
        limit: howMany(p, 500),
      });
    },
  },
  'task.delete': { tool: 'tasks.delete', changes: true, gone: true, input: (p) => ({ id: text(p('taskId')) }) },

  'appointment.book': {
    tool: 'calendars.bookings.create',
    changes: true,
    input: (p, zone) => {
      const more = (p('additionalFields', {}) ?? {}) as IDataObject;
      return given({
        calendarId: text(p('calendarId')),
        contactId: text(p('contactId')),
        start: instant(p('start'), zone),
        durationMinutes: more['durationMinutes'] === undefined ? undefined : Number(more['durationMinutes']),
        title: text(more['title']),
        userId: text(more['userId']),
      });
    },
  },
  'appointment.get': { tool: 'calendars.bookings.get', changes: false, input: (p) => ({ id: text(p('appointmentId')) }) },
  'appointment.reschedule': { tool: 'calendars.bookings.reschedule', changes: true, input: (p, zone) => ({ id: text(p('appointmentId')), start: instant(p('start'), zone) }) },
  'appointment.cancel': { tool: 'calendars.bookings.cancel', changes: true, input: (p) => ({ id: text(p('appointmentId')) }) },
  'appointment.list': {
    tool: 'calendars.bookings.list',
    changes: false,
    list: 'bookings',
    input: (p, zone) => {
      const more = (p('filters', {}) ?? {}) as IDataObject;
      return given({
        filter: text(more['show']) || 'upcoming',
        from: dayIn(more['from'], zone),
        to: dayIn(more['to'], zone),
        timeZone: zone,
        calendarIds: text(more['calendarId']) ? [text(more['calendarId'])] : undefined,
        contactId: text(more['contactId']),
        limit: howMany(p, 200),
      });
    },
  },
};

const SIMPLE: Record<string, string[]> = {
  contact: ['id', 'firstName', 'lastName', 'email', 'phone', 'companyName', 'type', 'tags', 'ownerId', 'createdAt'],
  opportunity: ['id', 'name', 'status', 'value', 'pipelineId', 'stageId', 'contactId', 'ownerId', 'expectedCloseDate', 'createdAt'],
  task: ['id', 'title', 'description', 'done', 'dueAt', 'priority', 'assigneeIds', 'recordIds', 'projectId', 'createdAt'],
  appointment: ['id', 'title', 'status', 'start', 'end', 'timeZone', 'calendarId', 'contactId', 'userIds', 'createdAt'],
};

const simplified = (resource: string, row: IDataObject): IDataObject => Object.fromEntries((SIMPLE[resource] ?? []).filter((key) => row[key] !== undefined).map((key) => [key, row[key]]));

const BEFORE_LOCATORS = { '@version': [1] };
const SINCE_LOCATORS = { '@version': [{ _cnd: { gte: 1.1 } }] };

const show = (resource: string, operations: string[], more: NonNullable<IDisplayOptions['show']> = {}): IDisplayOptions => ({ show: { resource: [resource], operation: operations, ...more } });
const users = { loadOptionsMethod: 'getUsers', loadOptionsDependsOn: ['subAccountId'] };

function recordField(name: string, displayName: string, resource: string, operations: string[], searchListMethod: string, description: string): INodeProperties[] {
  return [
    { displayName: `${displayName} ID`, name, type: 'string', required: true, default: '', description, displayOptions: show(resource, operations, BEFORE_LOCATORS) },
    {
      displayName,
      name,
      type: 'resourceLocator',
      required: true,
      default: { mode: 'list', value: '' },
      description,
      displayOptions: show(resource, operations, SINCE_LOCATORS),
      modes: [
        { displayName: 'From List', name: 'list', type: 'list', typeOptions: { searchListMethod, searchable: true } },
        { displayName: 'By ID', name: 'id', type: 'string', placeholder: 'e.g. 0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b' },
      ],
    },
  ];
}

const contactMore: INodeProperties[] = [
  { displayName: 'City', name: 'city', type: 'string', default: '' },
  { displayName: 'Company Name', name: 'companyName', type: 'string', default: '' },
  { displayName: 'Custom Fields', name: 'customFields', type: 'json', default: '{}', description: 'Custom field values by their key, such as {"budget": 5000}' },
  { displayName: 'Date of Birth', name: 'dateOfBirth', type: 'dateTime', default: '' },
  { displayName: 'Source', name: 'source', type: 'string', default: '', description: 'Where the Contact came from, such as "webinar" or "facebook-ad"' },
  { displayName: 'Time Zone', name: 'timeZone', type: 'string', default: '', placeholder: 'e.g. Europe/London' },
  { displayName: 'Type', name: 'type', type: 'options', default: 'lead', options: [{ name: 'Lead', value: 'lead' }, { name: 'Customer', value: 'customer' }] },
];

const contactTags: INodeProperties = { displayName: 'Tags', name: 'tags', type: 'string', default: '', description: "Comma-separated; a new tag joins the Sub-account's tags" };

const contactNames: INodeProperties[] = [
  { displayName: 'Email', name: 'email', type: 'string', placeholder: 'e.g. nathan@example.com', default: '' },
  { displayName: 'First Name', name: 'firstName', type: 'string', placeholder: 'e.g. Nathan', default: '' },
  { displayName: 'Last Name', name: 'lastName', type: 'string', placeholder: 'e.g. Smith', default: '' },
  { displayName: 'Phone', name: 'phone', type: 'string', placeholder: 'e.g. +12025550143', default: '', description: "With its country code, such as +12025550143; without one, the Sub-account's country is taken" },
];

const findLimit: INodeProperties = { displayName: 'Limit', name: 'limit', type: 'number', typeOptions: { minValue: 1, maxValue: 500 }, default: 50, description: 'Max number of results to return' };

const manyFields = (resource: string, operation: string, most: number, filters: INodeProperties[]): INodeProperties[] => [
  { displayName: 'Return All', name: 'returnAll', type: 'boolean', default: false, displayOptions: show(resource, [operation]), description: 'Whether to return all results or only up to a given limit' },
  { displayName: 'Limit', name: 'limit', type: 'number', typeOptions: { minValue: 1, maxValue: most }, default: 50, displayOptions: show(resource, [operation], { returnAll: [false] }), description: 'Max number of results to return' },
  { displayName: 'Filters', name: 'filters', type: 'collection', placeholder: 'Add Filter', default: {}, displayOptions: show(resource, [operation]), options: filters },
];

const simplify = (resource: string, operations: string[]): INodeProperties => ({
  displayName: 'Simplify',
  name: 'simplify',
  type: 'boolean',
  default: true,
  displayOptions: show(resource, operations, SINCE_LOCATORS),
  description: 'Whether to return a simplified version of the response instead of the raw data',
});

const statuses: INodePropertyOptions[] = [
  { name: 'Abandoned', value: 'abandoned' },
  { name: 'Lost', value: 'lost' },
  { name: 'Open', value: 'open' },
  { name: 'Won', value: 'won' },
];

const properties: INodeProperties[] = [
  {
    displayName: 'Sub-Account Name or ID',
    name: 'subAccountId',
    type: 'options',
    typeOptions: { loadOptionsMethod: 'getSubAccounts' },
    default: '',
    description: 'The Sub-account to act in. Leave it on Default for the one the credential names, or the key was made for. A master key lists every Sub-account. Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>.',
  },
  {
    displayName: 'Resource',
    name: 'resource',
    type: 'options',
    noDataExpression: true,
    default: 'contact',
    options: [
      { name: 'Any Action', value: 'action', description: 'Run any madOps action the key may call, with JSON input' },
      { name: 'Appointment', value: 'appointment' },
      { name: 'Contact', value: 'contact' },
      { name: 'Message', value: 'message' },
      { name: 'Note', value: 'note' },
      { name: 'Opportunity', value: 'opportunity' },
      { name: 'Task', value: 'task' },
    ],
  },

  {
    displayName: 'Operation',
    name: 'operation',
    type: 'options',
    noDataExpression: true,
    displayOptions: { show: { resource: ['contact'] } },
    default: 'create',
    options: [
      { name: 'Add Tag', value: 'addTag', action: 'Add tag to contact', description: 'Add one or more tags to a Contact' },
      { name: 'Create', value: 'create', action: 'Create contact', description: 'Create a new Contact' },
      { name: 'Create or Update', value: 'upsert', action: 'Create or update contact', description: 'Create a new Contact, or update the current one if it already exists (upsert)' },
      { name: 'Delete', value: 'delete', action: 'Delete contact', description: 'Move a Contact to the trash, where it can be restored for 90 days' },
      { name: 'Find', value: 'find', action: 'Find contact by email or phone', description: 'Look a Contact up by its email or phone' },
      { name: 'Get', value: 'get', action: 'Get contact', description: 'Retrieve a Contact' },
      { name: 'Get Many', value: 'getAll', action: 'Get many contacts', description: 'Retrieve a list of Contacts' },
      { name: 'Remove Tag', value: 'removeTag', action: 'Remove tag from contact', description: 'Take one or more tags off a Contact' },
      { name: 'Update', value: 'update', action: 'Update contact', description: 'Change the fields of a Contact' },
    ],
  },
  {
    displayName: 'Operation',
    name: 'operation',
    type: 'options',
    noDataExpression: true,
    displayOptions: { show: { resource: ['opportunity'] } },
    default: 'create',
    options: [
      { name: 'Create', value: 'create', action: 'Create opportunity', description: 'Create a new Opportunity in a pipeline' },
      { name: 'Delete', value: 'delete', action: 'Delete opportunity', description: 'Move an Opportunity to the trash, where it can be restored for 90 days' },
      { name: 'Get', value: 'get', action: 'Get opportunity', description: 'Retrieve an Opportunity' },
      { name: 'Get Many', value: 'getAll', action: 'Get many opportunities', description: 'Retrieve a list of Opportunities' },
      { name: 'Move to Stage', value: 'move', action: 'Move opportunity to stage', description: 'Move an Opportunity to another stage or pipeline' },
      { name: 'Set Status', value: 'setStatus', action: 'Set opportunity status', description: 'Mark an Opportunity open, won, lost or abandoned' },
      { name: 'Update', value: 'update', action: 'Update opportunity', description: 'Change the fields of an Opportunity' },
    ],
  },
  {
    displayName: 'Operation',
    name: 'operation',
    type: 'options',
    noDataExpression: true,
    displayOptions: { show: { resource: ['message'] } },
    default: 'sendText',
    options: [
      { name: 'Send Email', value: 'sendEmail', action: 'Send email to contact', description: 'Send an email to a Contact' },
      { name: 'Send Text', value: 'sendText', action: 'Send text to contact', description: 'Send a text message (SMS) to a Contact' },
    ],
  },
  {
    displayName: 'Operation',
    name: 'operation',
    type: 'options',
    noDataExpression: true,
    displayOptions: { show: { resource: ['note'] } },
    default: 'create',
    options: [
      { name: 'Create', value: 'create', action: 'Create note', description: 'Add a note to a Contact or another Record' },
    ],
  },
  {
    displayName: 'Operation',
    name: 'operation',
    type: 'options',
    noDataExpression: true,
    displayOptions: { show: { resource: ['task'] } },
    default: 'create',
    options: [
      { name: 'Complete', value: 'complete', action: 'Complete task', description: 'Mark a Task as done' },
      { name: 'Create', value: 'create', action: 'Create task', description: 'Create a new Task' },
      { name: 'Delete', value: 'delete', action: 'Delete task', description: 'Move a Task and its subtasks to the trash, where they can be restored for 90 days' },
      { name: 'Get', value: 'get', action: 'Get task', description: 'Retrieve a Task' },
      { name: 'Get Many', value: 'getAll', action: 'Get many tasks', description: 'Retrieve a list of Tasks' },
      { name: 'Update', value: 'update', action: 'Update task', description: 'Change the fields of a Task' },
    ],
  },
  {
    displayName: 'Operation',
    name: 'operation',
    type: 'options',
    noDataExpression: true,
    displayOptions: { show: { resource: ['appointment'] } },
    default: 'list',
    options: [
      { name: 'Book', value: 'book', action: 'Book appointment', description: 'Book a time on a Calendar for a Contact' },
      { name: 'Cancel', value: 'cancel', action: 'Cancel appointment', description: 'Cancel an appointment and free its time' },
      { name: 'Get', value: 'get', action: 'Get appointment', description: 'Retrieve an appointment' },
      { name: 'Get Many', value: 'list', action: 'Get many appointments', description: 'Retrieve a list of appointments' },
      { name: 'Reschedule', value: 'reschedule', action: 'Reschedule appointment', description: 'Move an appointment to another time' },
    ],
  },
  {
    displayName: 'Operation',
    name: 'operation',
    type: 'options',
    noDataExpression: true,
    displayOptions: { show: { resource: ['action'] } },
    default: 'run',
    options: [
      { name: 'Run', value: 'run', action: 'Run any action', description: 'Run any action the key may call, with its input as JSON' },
    ],
  },

  ...recordField('contactId', 'Contact', 'contact', ['get', 'update', 'delete', 'addTag', 'removeTag'], 'searchContacts', 'The Contact to act on'),
  ...contactNames.map((f) => ({ ...f, displayOptions: show('contact', ['create', 'upsert']) })),
  { displayName: 'Additional Fields', name: 'additionalFields', type: 'collection', placeholder: 'Add Field', default: {}, displayOptions: show('contact', ['create']), options: [...contactMore, { displayName: 'Owner Name or ID', name: 'ownerId', type: 'options', typeOptions: users, default: '', description: 'Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' }, contactTags] },
  { displayName: 'Additional Fields', name: 'additionalFields', type: 'collection', placeholder: 'Add Field', default: {}, displayOptions: show('contact', ['upsert']), options: [...contactMore, { ...contactTags, description: 'Comma-separated; added to the tags a Contact found has' }] },
  { displayName: 'Update Fields', name: 'updateFields', type: 'collection', placeholder: 'Add Field', default: {}, displayOptions: show('contact', ['update']), options: [...contactNames, ...contactMore] },
  { displayName: 'Find By', name: 'findBy', type: 'options', default: 'email', displayOptions: show('contact', ['find']), options: [{ name: 'Email', value: 'email' }, { name: 'Phone', value: 'phone' }] },
  { displayName: 'Value', name: 'value', type: 'string', required: true, default: '', displayOptions: show('contact', ['find']), description: 'The email, or the phone: with its country code (+12025550143) it matches whole; without one, it finds the Contacts whose phone holds its digits' },
  { ...findLimit, default: 10, displayOptions: show('contact', ['find'], BEFORE_LOCATORS) },
  { ...findLimit, displayOptions: show('contact', ['find'], SINCE_LOCATORS) },
  ...manyFields('contact', 'getAll', 500, [
    { displayName: 'Owner Name or ID', name: 'ownerId', type: 'options', typeOptions: users, default: '', description: 'Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' },
    { displayName: 'Search', name: 'search', type: 'string', default: '', placeholder: 'e.g. Nathan Smith', description: 'Words the name, email, phone or company holds' },
    { displayName: 'Tags', name: 'tags', type: 'string', default: '', placeholder: 'e.g. vip, webinar', description: 'Comma-separated tag names; a Contact must have each of them' },
    { displayName: 'Type', name: 'type', type: 'options', default: 'lead', options: [{ name: 'Customer', value: 'customer' }, { name: 'Lead', value: 'lead' }], description: 'Whether the Contact is a lead or a customer' },
  ]),
  { displayName: 'Tags', name: 'tags', type: 'string', required: true, default: '', displayOptions: show('contact', ['addTag', 'removeTag']), description: 'Comma-separated tag names' },

  simplify('contact', ['find', 'get', 'getAll']),

  ...recordField('opportunityId', 'Opportunity', 'opportunity', ['get', 'update', 'delete', 'move', 'setStatus'], 'searchOpportunities', 'The Opportunity to act on'),
  { displayName: 'Name', name: 'name', type: 'string', required: true, default: '', displayOptions: show('opportunity', ['create']) },
  { displayName: 'Pipeline Name or ID', name: 'pipelineId', type: 'options', required: true, typeOptions: { loadOptionsMethod: 'getPipelines', loadOptionsDependsOn: ['subAccountId'] }, default: '', displayOptions: show('opportunity', ['create', 'move']), description: 'Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' },
  { displayName: 'Stage Name or ID', name: 'stageId', type: 'options', required: true, typeOptions: { loadOptionsMethod: 'getStages', loadOptionsDependsOn: ['subAccountId', 'pipelineId'] }, default: '', displayOptions: show('opportunity', ['create', 'move']), description: 'Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' },
  ...recordField('contactId', 'Contact', 'opportunity', ['create'], 'searchContacts', 'The Contact the Opportunity is for'),
  { displayName: 'Status', name: 'status', type: 'options', required: true, default: 'won', displayOptions: show('opportunity', ['setStatus']), options: statuses },
  { displayName: 'Lost Reason', name: 'lostReason', type: 'string', default: '', displayOptions: { show: { resource: ['opportunity'], operation: ['setStatus'], status: ['lost'] } }, description: "One of the Sub-account's lost reasons" },
  {
    displayName: 'Additional Fields',
    name: 'additionalFields',
    type: 'collection',
    placeholder: 'Add Field',
    default: {},
    displayOptions: show('opportunity', ['create']),
    options: [
      { displayName: 'Custom Fields', name: 'customFields', type: 'json', default: '{}' },
      { displayName: 'Expected Close Date', name: 'expectedCloseDate', type: 'dateTime', default: '' },
      { displayName: 'Owner Name or ID', name: 'ownerId', type: 'options', typeOptions: users, default: '', description: 'Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' },
      { displayName: 'Source', name: 'source', type: 'string', default: '' },
      { displayName: 'Status', name: 'status', type: 'options', default: 'open', options: statuses },
      { displayName: 'Tags', name: 'tags', type: 'string', default: '', description: 'Comma-separated' },
      { displayName: 'Value', name: 'value', type: 'number', default: 0, description: "In the Sub-account's currency, such as 500 or 750.5" },
    ],
  },
  {
    displayName: 'Update Fields',
    name: 'updateFields',
    type: 'collection',
    placeholder: 'Add Field',
    default: {},
    displayOptions: show('opportunity', ['update']),
    options: [
      { displayName: 'Contact ID', name: 'contactId', type: 'string', default: '' },
      { displayName: 'Custom Fields', name: 'customFields', type: 'json', default: '{}' },
      { displayName: 'Expected Close Date', name: 'expectedCloseDate', type: 'dateTime', default: '' },
      { displayName: 'Name', name: 'name', type: 'string', default: '' },
      { displayName: 'Owner Name or ID', name: 'ownerId', type: 'options', typeOptions: users, default: '', description: 'Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' },
      { displayName: 'Source', name: 'source', type: 'string', default: '' },
      { displayName: 'Value', name: 'value', type: 'number', default: 0, description: "In the Sub-account's currency" },
    ],
  },

  ...manyFields('opportunity', 'getAll', 500, [
    { displayName: 'Contact ID', name: 'contactId', type: 'string', default: '', description: 'Only Opportunities for this Contact' },
    { displayName: 'Owner Name or ID', name: 'ownerId', type: 'options', typeOptions: users, default: '', description: 'Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' },
    { displayName: 'Pipeline Name or ID', name: 'pipelineId', type: 'options', typeOptions: { loadOptionsMethod: 'getPipelines', loadOptionsDependsOn: ['subAccountId'] }, default: '', description: 'Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' },
    { displayName: 'Search', name: 'search', type: 'string', default: '', placeholder: 'e.g. website redesign', description: "Words the Opportunity's name holds" },
    { displayName: 'Status', name: 'status', type: 'options', default: 'open', options: statuses, description: 'Only Opportunities with this status' },
  ]),
  simplify('opportunity', ['get', 'getAll']),

  ...recordField('contactId', 'Contact', 'message', ['sendText', 'sendEmail'], 'searchContacts', 'The Contact to send to'),
  { displayName: 'Subject', name: 'subject', type: 'string', required: true, default: '', displayOptions: show('message', ['sendEmail']) },
  {
    displayName: 'Message',
    name: 'message',
    type: 'string',
    typeOptions: { rows: 4 },
    required: true,
    default: '',
    displayOptions: show('message', ['sendText', 'sendEmail']),
    description: 'Merge fields such as {{contact.first_name|there}} fill from the Contact',
  },
  {
    displayName: 'Additional Fields',
    name: 'additionalFields',
    type: 'collection',
    placeholder: 'Add Field',
    default: {},
    displayOptions: show('message', ['sendEmail']),
    options: [
      { displayName: 'From Name', name: 'fromName', type: 'string', default: '' },
      { displayName: 'HTML', name: 'html', type: 'string', typeOptions: { rows: 4 }, default: '', description: 'The email as HTML, in place of the message as plain text' },
      { displayName: 'Reply To', name: 'replyTo', type: 'string', default: '' },
    ],
  },
  { displayName: 'Sends cannot be undone. One the Contact\'s consent does not allow is kept as blocked and not sent: the output\'s status says which.', name: 'sendNotice', type: 'notice', default: '', displayOptions: show('message', ['sendText', 'sendEmail']) },

  ...recordField('recordId', 'Contact or Record', 'note', ['create'], 'searchContacts', 'The Contact the note is on, or another Record by its ID'),
  { displayName: 'Note', name: 'body', type: 'string', typeOptions: { rows: 4 }, required: true, default: '', displayOptions: show('note', ['create']) },

  ...recordField('taskId', 'Task', 'task', ['get', 'update', 'delete', 'complete'], 'searchTasks', 'The Task to act on'),
  { displayName: 'Title', name: 'title', type: 'string', required: true, default: '', displayOptions: show('task', ['create']) },
  ...(['additionalFields', 'updateFields'] as const).map(
    (name): INodeProperties => ({
      displayName: name === 'additionalFields' ? 'Additional Fields' : 'Update Fields',
      name,
      type: 'collection',
      placeholder: 'Add Field',
      default: {},
      displayOptions: show('task', [name === 'additionalFields' ? 'create' : 'update']),
      options: [
        { displayName: 'Assignee Names or IDs', name: 'assigneeIds', type: 'multiOptions', typeOptions: users, default: [], description: 'Choose from the list, or specify IDs using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' },
        { displayName: 'Description', name: 'description', type: 'string', typeOptions: { rows: 3 }, default: '' },
        { displayName: 'Due At', name: 'dueAt', type: 'dateTime', default: '' },
        { displayName: 'Priority', name: 'priority', type: 'options', default: 'normal', options: ['low', 'normal', 'high', 'urgent'].map((s) => ({ name: s[0]?.toUpperCase() + s.slice(1), value: s })) },
        { displayName: 'Related Record IDs', name: 'recordIds', type: 'string', default: '', description: 'Comma-separated IDs of the Contacts or other Records the Task is about' },
        ...(name === 'updateFields' ? [{ displayName: 'Title', name: 'title', type: 'string' as const, default: '' }] : []),
      ],
    }),
  ),

  ...manyFields('task', 'getAll', 500, [
    { displayName: 'Assignee Name or ID', name: 'assigneeId', type: 'options', typeOptions: users, default: '', description: 'Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' },
    { displayName: 'Due From', name: 'dueFrom', type: 'dateTime', default: '', description: 'Only Tasks due at this time or later' },
    { displayName: 'Due To', name: 'dueTo', type: 'dateTime', default: '', description: 'Only Tasks due by this time' },
    { displayName: 'Search', name: 'search', type: 'string', default: '', placeholder: 'e.g. follow up', description: "Words the Task's title holds" },
    { displayName: 'Show', name: 'show', type: 'options', default: 'open', options: [{ name: 'All', value: 'all' }, { name: 'Done', value: 'done' }, { name: 'Open', value: 'open' }], description: 'Which Tasks to return; open ones unless you choose' },
  ]),
  simplify('task', ['get', 'getAll']),

  ...recordField('appointmentId', 'Appointment', 'appointment', ['get', 'reschedule', 'cancel'], 'searchAppointments', 'The appointment to act on'),
  { displayName: 'Calendar Name or ID', name: 'calendarId', type: 'options', required: true, typeOptions: { loadOptionsMethod: 'getCalendars', loadOptionsDependsOn: ['subAccountId'] }, default: '', displayOptions: show('appointment', ['book']), description: 'Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' },
  ...recordField('contactId', 'Contact', 'appointment', ['book'], 'searchContacts', 'The Contact the appointment is with'),
  { displayName: 'Start', name: 'start', type: 'dateTime', required: true, default: '', displayOptions: show('appointment', ['book', 'reschedule']), description: 'A time the Calendar offers; one no longer free is refused' },
  {
    displayName: 'Additional Fields',
    name: 'additionalFields',
    type: 'collection',
    placeholder: 'Add Field',
    default: {},
    displayOptions: show('appointment', ['book']),
    options: [
      { displayName: 'Duration (Minutes)', name: 'durationMinutes', type: 'number', typeOptions: { minValue: 1 }, default: 30 },
      { displayName: 'Title', name: 'title', type: 'string', default: '' },
      { displayName: 'User Name or ID', name: 'userId', type: 'options', typeOptions: users, default: '', description: 'Who the appointment is with. Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>.' },
    ],
  },
  ...manyFields('appointment', 'list', 200, [
    { displayName: 'Calendar Name or ID', name: 'calendarId', type: 'options', typeOptions: { loadOptionsMethod: 'getCalendars', loadOptionsDependsOn: ['subAccountId'] }, default: '', description: 'Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>' },
    { displayName: 'Contact ID', name: 'contactId', type: 'string', default: '', description: 'Only appointments with this Contact' },
    { displayName: 'From', name: 'from', type: 'dateTime', default: '', description: 'The first day' },
    { displayName: 'Show', name: 'show', type: 'options', default: 'upcoming', options: [{ name: 'All', value: 'all' }, { name: 'Cancelled', value: 'cancelled' }, { name: 'Upcoming', value: 'upcoming' }], description: 'Which appointments to return' },
    { displayName: 'To', name: 'to', type: 'dateTime', default: '', description: 'The last day' },
  ]),
  simplify('appointment', ['get', 'list']),

  { displayName: 'Action Name or ID', name: 'tool', type: 'options', required: true, typeOptions: { loadOptionsMethod: 'getTools' }, default: '', displayOptions: show('action', ['run']), description: 'Any action the key may call. An expression gives its name, such as contacts.list. Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>.' },
  { displayName: 'Input (JSON)', name: 'input', type: 'json', default: '{}', displayOptions: show('action', ['run']), description: "The action's input as JSON, as the madOps API docs give it" },

  {
    displayName: 'Options',
    name: 'options',
    type: 'collection',
    placeholder: 'Add Option',
    default: {},
    options: [
      { displayName: 'Approval ID', name: 'approvalId', type: 'string', default: '', description: 'Carries on with a change a person approved in madOps' },
      {
        displayName: 'Operation ID',
        name: 'operationId',
        type: 'string',
        default: '',
        description:
          'Makes a change act once for this value: run again with the same one and madOps answers what it did the first time. Without it, retries within one execution act once. Use something unique to the event, such as the trigger\'s event ID.',
      },
    ],
  },
];

interface Command {
  tool: string;
  title: string;
  description: string;
  changes: boolean;
}

const manifests = new Map<string, { at: number; commands: Command[] }>();
const MANIFEST_FRESH_MS = 5 * 60 * 1000;

async function commands(ctx: IExecuteFunctions | ILoadOptionsFunctions, sub: CallOptions): Promise<Command[]> {
  const credentials = await ctx.getCredentials(CREDENTIAL);
  const key = createHash('sha256').update([text(credentials['baseUrl']), text(credentials['apiKey']), sub.subAccountId ?? text(credentials['subAccountId'])].join('\n')).digest('hex');
  const kept = manifests.get(key);
  if (kept && Date.now() - kept.at < MANIFEST_FRESH_MS) return kept.commands;
  const data = (await callTool(ctx, 'cli.manifest.get', false, {}, sub)) as { commands?: Command[] };
  const list = data.commands ?? [];
  manifests.set(key, { at: Date.now(), commands: list });
  return list;
}

const sub = (ctx: ILoadOptionsFunctions) => subAccountOf(ctx.getCurrentNodeParameter('subAccountId'));

async function searched(ctx: ILoadOptionsFunctions, tool: string, list: string, conditions: IDataObject[], cursor: string | undefined, nameOf: (row: IDataObject) => string, more: IDataObject = {}): Promise<INodeListSearchResult> {
  const data = (await callTool(ctx, tool, false, given({ ...more, filter: more['filter'] ?? allOf(conditions), limit: 50, cursor }), sub(ctx))) as IDataObject;
  const next = text(data['cursor']);
  return { results: ((data[list] ?? []) as IDataObject[]).map((row) => ({ name: nameOf(row) || text(row['id']), value: text(row['id']) })), ...(next ? { paginationToken: next } : {}) };
}

const contactName = (row: IDataObject): string => {
  const name = [text(row['firstName']), text(row['lastName'])].filter(Boolean).join(' ');
  const reached = text(row['email']) || text(row['phone']);
  return name && reached ? `${name} (${reached})` : name || reached;
};

const named = (rows: { id: string; name: string }[]): INodePropertyOptions[] => rows.map((r) => ({ name: r.name, value: r.id }));

export class Madops implements INodeType {
  description: INodeTypeDescription = {
    displayName: 'madOps',
    name: 'madops',
    icon: { light: 'file:madops.svg', dark: 'file:madops.dark.svg' },
    group: ['transform'],
    version: [1, 1.1],
    defaultVersion: 1.1,
    subtitle: '={{$parameter["operation"] + ": " + $parameter["resource"]}}',
    description: 'Work with Contacts, Opportunities, messages, notes, Tasks and appointments in madOps, or run any madOps action',
    defaults: { name: 'madOps' },
    inputs: [NodeConnectionTypes.Main],
    outputs: [NodeConnectionTypes.Main],
    usableAsTool: true,
    credentials: [{ name: CREDENTIAL, required: true }],
    properties,
  };

  methods = {
    loadOptions: {
      getSubAccounts(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        return subAccountChoices(this);
      },
      async getPipelines(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        return choices(this, async () => named(((await callTool(this, 'pipelines.list', false, {}, sub(this))) as { pipelines: { id: string; name: string }[] }).pipelines));
      },
      async getStages(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        const pipelineId = text(this.getCurrentNodeParameter('pipelineId'));
        if (!pipelineId) return [];
        return choices(this, async () => named(((await callTool(this, 'pipelines.get', false, { id: pipelineId }, sub(this))) as { stages: { id: string; name: string }[] }).stages));
      },
      async getUsers(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        return choices(this, async () => named(await everyPage<{ id: string; name: string }>(this, 'users.list', 'users', sub(this))));
      },
      async getCalendars(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        return choices(this, async () => named(((await callTool(this, 'calendars.list', false, {}, sub(this))) as { calendars: { id: string; name: string }[] }).calendars));
      },
      async getTools(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        return [...(await commands(this, sub(this)))]
          .sort((a, b) => a.tool.localeCompare(b.tool))
          .map((c) => ({ name: `${c.tool}: ${c.title}`, value: c.tool, description: c.description }));
      },
    },
    listSearch: {
      searchContacts(this: ILoadOptionsFunctions, filter?: string, cursor?: string): Promise<INodeListSearchResult> {
        return searched(this, 'contacts.list', 'contacts', holding(SEARCHED, filter ?? ''), cursor, contactName);
      },
      searchOpportunities(this: ILoadOptionsFunctions, filter?: string, cursor?: string): Promise<INodeListSearchResult> {
        return searched(this, 'opportunities.list', 'opportunities', holding(['name'], filter ?? ''), cursor, (row) => text(row['name']));
      },
      searchTasks(this: ILoadOptionsFunctions, filter?: string, cursor?: string): Promise<INodeListSearchResult> {
        return searched(this, 'tasks.list', 'tasks', holding(['title'], filter ?? ''), cursor, (row) => text(row['title']));
      },
      async searchAppointments(this: ILoadOptionsFunctions, filter?: string, cursor?: string): Promise<INodeListSearchResult> {
        const zone = this.getTimezone();
        const starts = (row: IDataObject): string => new Date(text(row['start'])).toLocaleString('en-GB', { timeZone: zone, dateStyle: 'medium', timeStyle: 'short' });
        const page = await searched(this, 'calendars.bookings.list', 'bookings', [], cursor, (row) => [starts(row), text(row['title'])].filter(Boolean).join(', '), { filter: 'all' });
        return { ...page, results: page.results.filter((r) => r.name.toLowerCase().includes((filter ?? '').toLowerCase())) };
      },
    },
  };

  async execute(this: IExecuteFunctions): Promise<INodeExecutionData[][]> {
    const items = this.getInputData();
    const out: INodeExecutionData[] = [];
    for (let i = 0; i < items.length; i++) {
      try {
        const p: Param = (name, fallback) => {
          const value: unknown = this.getNodeParameter(name, i, fallback);
          return value !== null && typeof value === 'object' && '__rl' in value ? (value as unknown as { value: unknown }).value : value;
        };
        const resource = text(p('resource'));
        const operation = text(p('operation'));
        let tool: string;
        let changes: boolean;
        let input: IDataObject;
        let list: string | undefined;
        let gone: true | undefined;
        if (resource === 'action') {
          tool = text(p('tool'));
          const command = (await commands(this, subAccountOf(p('subAccountId', '')))).find((c) => c.tool === tool);
          if (!command) throw new NodeOperationError(this.getNode(), `"${tool}" is not an action this key may call`, { description: "Choose one from the list under 'Action Name or ID', or give the key the right it needs in madOps." });
          changes = command.changes;
          input = objectOf(p('input', '{}'), 'Input');
        } else {
          const op = OPERATIONS[`${resource}.${operation}`];
          if (!op) throw new NodeOperationError(this.getNode(), `The operation "${operation}" is not known for ${resource}`);
          ({ tool, changes, list, gone } = op);
          input = op.input(p, this.getTimezone());
        }
        const options = (p('options', {}) ?? {}) as IDataObject;
        const call = {
          ...subAccountOf(p('subAccountId', '')),
          ...(changes ? { operationId: operationIdFor(this, i, text(options['operationId'])) } : {}),
          ...(text(options['approvalId']) ? { approvalId: text(options['approvalId']) } : {}),
        };
        const returnAll = list !== undefined && p('returnAll', false) === true;
        const rows: IDataObject[] = [];
        for (let page = input; ; ) {
          const data = (await callTool(this, tool, changes, page, call)) as IDataObject;
          if (list === undefined) {
            rows.push(gone ? { deleted: true } : data);
            break;
          }
          rows.push(...((data[list] ?? []) as IDataObject[]));
          const cursor = data['cursor'];
          if (!returnAll || typeof cursor !== 'string' || cursor === '') break;
          page = { ...input, cursor };
        }
        const simple = SIMPLE[resource] !== undefined && !changes && p('simplify', false) === true;
        for (const row of rows) out.push({ json: simple ? simplified(resource, row) : row, pairedItem: { item: i } });
      } catch (error) {
        const known = nodeErrorOf(this.getNode(), error, i);
        if (!this.continueOnFail()) throw known;
        out.push({ json: { error: sentences(known.message, known.description), ...(known instanceof MadopsError ? { code: known.code } : {}) }, pairedItem: { item: i } });
      }
    }
    return [out];
  }
}
