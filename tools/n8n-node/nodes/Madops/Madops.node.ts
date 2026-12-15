// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { IDataObject, IExecuteFunctions, ILoadOptionsFunctions, INodeExecutionData, INodeProperties, INodePropertyOptions, INodeType, INodeTypeDescription } from '../../n8n.ts';
import { CREDENTIAL, baseUrlOf, callTool, choices, everyPage, operationIdFor, subAccountOf, testCredential, type CallOptions } from './api.ts';

type Param = (name: string, fallback?: unknown) => unknown;

interface Operation {
  tool: string;
  changes: boolean;
  input: (p: Param, zone: string) => IDataObject;
  list?: string;
}

const text = (value: unknown): string => (typeof value === 'string' ? value.trim() : typeof value === 'number' || typeof value === 'boolean' ? String(value) : '');

const words = (value: unknown): string => (typeof value === 'string' ? value : text(value));

const without = (fields: IDataObject, ...names: string[]): IDataObject => Object.fromEntries(Object.entries(fields).filter(([key]) => !names.includes(key)));

const listOf = (value: unknown): string[] => (Array.isArray(value) ? value.map(text) : text(value).split(',')).map((v) => v.trim()).filter(Boolean);

function objectOf(value: unknown, name: string): IDataObject {
  if (value === undefined || value === null || value === '') return {};
  const parsed: unknown = typeof value === 'string' ? JSON.parse(value) : value;
  if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) throw new Error(`${name} must be a JSON object, such as {"key": "value"}.`);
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
  if (Number.isNaN(date.getTime())) throw new Error(`"${given}" is not a date.`);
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
    if (Number.isNaN(date.getTime())) throw new Error(`"${given}" is not a date and time.`);
    return date.toISOString();
  }
  const wall = new Date(`${given.includes('T') ? given : `${given}T00:00:00`}Z`).getTime();
  if (Number.isNaN(wall)) throw new Error(`"${given}" is not a date and time.`);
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
        limit: p('returnAll', false) === true ? 200 : Number(p('limit', 50)),
      });
    },
  },
};

const show = (resource: string, operations: string[]) => ({ show: { resource: [resource], operation: operations } });
const users = { loadOptionsMethod: 'getUsers', loadOptionsDependsOn: ['subAccountId'] };

function idField(name: string, displayName: string, resource: string, operations: string[], description: string): INodeProperties {
  return { displayName, name, type: 'string', required: true, default: '', description, displayOptions: show(resource, operations) };
}

const contactMore: INodeProperties[] = [
  { displayName: 'City', name: 'city', type: 'string', default: '' },
  { displayName: 'Company Name', name: 'companyName', type: 'string', default: '' },
  { displayName: 'Custom Fields', name: 'customFields', type: 'json', default: '{}', description: 'Custom field values by their key, such as {"budget": 5000}' },
  { displayName: 'Date of Birth', name: 'dateOfBirth', type: 'dateTime', default: '' },
  { displayName: 'Source', name: 'source', type: 'string', default: '', description: 'Where the Contact came from, such as "webinar" or "facebook-ad"' },
  { displayName: 'Time Zone', name: 'timeZone', type: 'string', default: '', placeholder: 'Europe/London' },
  { displayName: 'Type', name: 'type', type: 'options', default: 'lead', options: [{ name: 'Lead', value: 'lead' }, { name: 'Customer', value: 'customer' }] },
];

const contactTags: INodeProperties = { displayName: 'Tags', name: 'tags', type: 'string', default: '', description: "Comma-separated; a new tag joins the Sub-account's tags" };

const contactNames: INodeProperties[] = [
  { displayName: 'Email', name: 'email', type: 'string', placeholder: 'name@example.com', default: '' },
  { displayName: 'First Name', name: 'firstName', type: 'string', default: '' },
  { displayName: 'Last Name', name: 'lastName', type: 'string', default: '' },
  { displayName: 'Phone', name: 'phone', type: 'string', default: '', description: "With its country code, such as +12025550143; without one, the Sub-account's country is taken" },
];

const properties: INodeProperties[] = [
  {
    displayName: 'Sub-account Name or ID',
    name: 'subAccountId',
    type: 'options',
    typeOptions: { loadOptionsMethod: 'getSubAccounts' },
    default: '',
    description: "The Sub-account to act in: the credential's Sub-account, or the key's own, unless you choose one. A master key lists every Sub-account. Choose from the list, or specify an ID using an expression.",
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
      { name: 'Add Tag', value: 'addTag', action: 'Add tags to a contact' },
      { name: 'Create', value: 'create', action: 'Create a contact' },
      { name: 'Create or Update', value: 'upsert', action: 'Create or update a contact by email or phone', description: 'Updates the Contact holding the email or phone, or adds one when none does' },
      { name: 'Find', value: 'find', action: 'Find contacts by email or phone' },
      { name: 'Get', value: 'get', action: 'Get a contact' },
      { name: 'Remove Tag', value: 'removeTag', action: 'Remove tags from a contact' },
      { name: 'Update', value: 'update', action: 'Update a contact' },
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
      { name: 'Create', value: 'create', action: 'Create an opportunity' },
      { name: 'Get', value: 'get', action: 'Get an opportunity' },
      { name: 'Move to Stage', value: 'move', action: 'Move an opportunity to a stage' },
      { name: 'Set Status', value: 'setStatus', action: 'Mark an opportunity open, won, lost or abandoned' },
      { name: 'Update', value: 'update', action: 'Update an opportunity' },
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
      { name: 'Send Email', value: 'sendEmail', action: 'Send an email to a contact' },
      { name: 'Send Text', value: 'sendText', action: 'Send a text to a contact' },
    ],
  },
  {
    displayName: 'Operation',
    name: 'operation',
    type: 'options',
    noDataExpression: true,
    displayOptions: { show: { resource: ['note'] } },
    default: 'create',
    options: [{ name: 'Create', value: 'create', action: 'Add a note to a contact' }],
  },
  {
    displayName: 'Operation',
    name: 'operation',
    type: 'options',
    noDataExpression: true,
    displayOptions: { show: { resource: ['task'] } },
    default: 'create',
    options: [
      { name: 'Complete', value: 'complete', action: 'Complete a task' },
      { name: 'Create', value: 'create', action: 'Create a task' },
      { name: 'Get', value: 'get', action: 'Get a task' },
      { name: 'Update', value: 'update', action: 'Update a task' },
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
      { name: 'Book', value: 'book', action: 'Book an appointment' },
      { name: 'Get', value: 'get', action: 'Get an appointment' },
      { name: 'Get Many', value: 'list', action: 'Get many appointments' },
    ],
  },
  {
    displayName: 'Operation',
    name: 'operation',
    type: 'options',
    noDataExpression: true,
    displayOptions: { show: { resource: ['action'] } },
    default: 'run',
    options: [{ name: 'Run', value: 'run', action: 'Run any madOps action' }],
  },

  idField('contactId', 'Contact ID', 'contact', ['get', 'update', 'addTag', 'removeTag'], "The Contact's ID"),
  ...contactNames.map((f) => ({ ...f, displayOptions: show('contact', ['create', 'upsert']) })),
  { displayName: 'Additional Fields', name: 'additionalFields', type: 'collection', placeholder: 'Add Field', default: {}, displayOptions: show('contact', ['create']), options: [...contactMore, { displayName: 'Owner Name or ID', name: 'ownerId', type: 'options', typeOptions: users, default: '', description: 'Choose from the list, or specify an ID using an expression' }, contactTags] },
  { displayName: 'Additional Fields', name: 'additionalFields', type: 'collection', placeholder: 'Add Field', default: {}, displayOptions: show('contact', ['upsert']), options: [...contactMore, { ...contactTags, description: 'Comma-separated; added to the tags a Contact found has' }] },
  { displayName: 'Update Fields', name: 'updateFields', type: 'collection', placeholder: 'Add Field', default: {}, displayOptions: show('contact', ['update']), options: [...contactNames, ...contactMore] },
  { displayName: 'Find By', name: 'findBy', type: 'options', default: 'email', displayOptions: show('contact', ['find']), options: [{ name: 'Email', value: 'email' }, { name: 'Phone', value: 'phone' }] },
  { displayName: 'Value', name: 'value', type: 'string', required: true, default: '', displayOptions: show('contact', ['find']), description: 'The email, or the phone: with its country code (+12025550143) it matches whole; without one, it finds the Contacts whose phone holds its digits' },
  { displayName: 'Limit', name: 'limit', type: 'number', typeOptions: { minValue: 1, maxValue: 500 }, default: 10, displayOptions: show('contact', ['find']), description: 'Max number of results to return' },
  { displayName: 'Tags', name: 'tags', type: 'string', required: true, default: '', displayOptions: show('contact', ['addTag', 'removeTag']), description: 'Comma-separated tag names' },

  idField('opportunityId', 'Opportunity ID', 'opportunity', ['get', 'update', 'move', 'setStatus'], "The Opportunity's ID"),
  { displayName: 'Name', name: 'name', type: 'string', required: true, default: '', displayOptions: show('opportunity', ['create']) },
  { displayName: 'Pipeline Name or ID', name: 'pipelineId', type: 'options', required: true, typeOptions: { loadOptionsMethod: 'getPipelines', loadOptionsDependsOn: ['subAccountId'] }, default: '', displayOptions: show('opportunity', ['create', 'move']), description: 'Choose from the list, or specify an ID using an expression' },
  { displayName: 'Stage Name or ID', name: 'stageId', type: 'options', required: true, typeOptions: { loadOptionsMethod: 'getStages', loadOptionsDependsOn: ['subAccountId', 'pipelineId'] }, default: '', displayOptions: show('opportunity', ['create', 'move']), description: 'Choose from the list, or specify an ID using an expression' },
  { displayName: 'Contact ID', name: 'contactId', type: 'string', required: true, default: '', displayOptions: show('opportunity', ['create']), description: 'The Contact it is for' },
  { displayName: 'Status', name: 'status', type: 'options', required: true, default: 'won', displayOptions: show('opportunity', ['setStatus']), options: ['open', 'won', 'lost', 'abandoned'].map((s) => ({ name: s[0]?.toUpperCase() + s.slice(1), value: s })) },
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
      { displayName: 'Owner Name or ID', name: 'ownerId', type: 'options', typeOptions: users, default: '', description: 'Choose from the list, or specify an ID using an expression' },
      { displayName: 'Source', name: 'source', type: 'string', default: '' },
      { displayName: 'Status', name: 'status', type: 'options', default: 'open', options: ['open', 'won', 'lost', 'abandoned'].map((s) => ({ name: s[0]?.toUpperCase() + s.slice(1), value: s })) },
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
      { displayName: 'Owner Name or ID', name: 'ownerId', type: 'options', typeOptions: users, default: '', description: 'Choose from the list, or specify an ID using an expression' },
      { displayName: 'Source', name: 'source', type: 'string', default: '' },
      { displayName: 'Value', name: 'value', type: 'number', default: 0, description: "In the Sub-account's currency" },
    ],
  },

  { displayName: 'Contact ID', name: 'contactId', type: 'string', required: true, default: '', displayOptions: show('message', ['sendText', 'sendEmail']), description: 'The Contact to send to' },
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

  { displayName: 'Contact or Record ID', name: 'recordId', type: 'string', required: true, default: '', displayOptions: show('note', ['create']), description: 'The Contact, or other Record, the note is on' },
  { displayName: 'Note', name: 'body', type: 'string', typeOptions: { rows: 4 }, required: true, default: '', displayOptions: show('note', ['create']) },

  idField('taskId', 'Task ID', 'task', ['get', 'update', 'complete'], "The Task's ID"),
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
        { displayName: 'Assignee Names or IDs', name: 'assigneeIds', type: 'multiOptions', typeOptions: users, default: [], description: 'Choose from the list, or specify IDs using an expression' },
        { displayName: 'Description', name: 'description', type: 'string', typeOptions: { rows: 3 }, default: '' },
        { displayName: 'Due At', name: 'dueAt', type: 'dateTime', default: '' },
        { displayName: 'Priority', name: 'priority', type: 'options', default: 'normal', options: ['low', 'normal', 'high', 'urgent'].map((s) => ({ name: s[0]?.toUpperCase() + s.slice(1), value: s })) },
        { displayName: 'Related Record IDs', name: 'recordIds', type: 'string', default: '', description: 'Comma-separated IDs of the Contacts or other Records the Task is about' },
        ...(name === 'updateFields' ? [{ displayName: 'Title', name: 'title', type: 'string' as const, default: '' }] : []),
      ],
    }),
  ),

  idField('appointmentId', 'Appointment ID', 'appointment', ['get'], "The appointment's ID"),
  { displayName: 'Calendar Name or ID', name: 'calendarId', type: 'options', required: true, typeOptions: { loadOptionsMethod: 'getCalendars', loadOptionsDependsOn: ['subAccountId'] }, default: '', displayOptions: show('appointment', ['book']), description: 'Choose from the list, or specify an ID using an expression' },
  { displayName: 'Contact ID', name: 'contactId', type: 'string', required: true, default: '', displayOptions: show('appointment', ['book']) },
  { displayName: 'Start', name: 'start', type: 'dateTime', required: true, default: '', displayOptions: show('appointment', ['book']), description: 'A time the Calendar offers; one no longer free is refused' },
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
      { displayName: 'User Name or ID', name: 'userId', type: 'options', typeOptions: users, default: '', description: 'Who the appointment is with. Choose from the list, or specify an ID using an expression.' },
    ],
  },
  { displayName: 'Return All', name: 'returnAll', type: 'boolean', default: false, displayOptions: show('appointment', ['list']), description: 'Whether to return all results or only up to a given limit' },
  { displayName: 'Limit', name: 'limit', type: 'number', typeOptions: { minValue: 1, maxValue: 200 }, default: 50, displayOptions: { show: { resource: ['appointment'], operation: ['list'], returnAll: [false] } }, description: 'Max number of results to return' },
  {
    displayName: 'Filters',
    name: 'filters',
    type: 'collection',
    placeholder: 'Add Filter',
    default: {},
    displayOptions: show('appointment', ['list']),
    options: [
      { displayName: 'Calendar Name or ID', name: 'calendarId', type: 'options', typeOptions: { loadOptionsMethod: 'getCalendars', loadOptionsDependsOn: ['subAccountId'] }, default: '', description: 'Choose from the list, or specify an ID using an expression' },
      { displayName: 'Contact ID', name: 'contactId', type: 'string', default: '' },
      { displayName: 'From', name: 'from', type: 'dateTime', default: '', description: 'The first day' },
      { displayName: 'Show', name: 'show', type: 'options', default: 'upcoming', options: [{ name: 'Upcoming', value: 'upcoming' }, { name: 'Cancelled', value: 'cancelled' }, { name: 'All', value: 'all' }] },
      { displayName: 'To', name: 'to', type: 'dateTime', default: '', description: 'The last day' },
    ],
  },

  { displayName: 'Action Name or ID', name: 'tool', type: 'options', required: true, typeOptions: { loadOptionsMethod: 'getTools' }, default: '', displayOptions: show('action', ['run']), description: 'Any action the key may call. Choose from the list, or specify its name (such as contacts.list) using an expression.' },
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
  const key = `${baseUrlOf(credentials['baseUrl'])}\n${text(credentials['apiKey'])}\n${sub.subAccountId ?? text(credentials['subAccountId'])}`;
  const kept = manifests.get(key);
  if (kept && Date.now() - kept.at < MANIFEST_FRESH_MS) return kept.commands;
  const data = (await callTool(ctx, 'cli.manifest.get', false, {}, sub)) as { commands?: Command[] };
  const list = data.commands ?? [];
  manifests.set(key, { at: Date.now(), commands: list });
  return list;
}

const description: INodeTypeDescription = {
  displayName: 'madOps',
  name: 'madops',
  icon: 'file:madops.svg',
  group: ['transform'],
  version: 1,
  subtitle: '={{$parameter["operation"] + ": " + $parameter["resource"]}}',
  description: 'Work with Contacts, Opportunities, messages, notes, Tasks and appointments in madOps, or run any madOps action',
  defaults: { name: 'madOps' },
  inputs: ['main'],
  outputs: ['main'],
  usableAsTool: true,
  credentials: [{ name: CREDENTIAL, required: true, testedBy: 'madopsApiTest' }],
  properties,
};

const sub = (ctx: ILoadOptionsFunctions) => subAccountOf(ctx.getCurrentNodeParameter('subAccountId'));
const named = (rows: { id: string; name: string }[]): INodePropertyOptions[] => rows.map((r) => ({ name: r.name, value: r.id }));

export class Madops implements INodeType {
  description = description;

  methods = {
    credentialTest: { madopsApiTest: testCredential },
    loadOptions: {
      async getSubAccounts(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        const own = { name: "Default (the credential's, or the key's own)", value: '' };
        return [own, ...(await choices(async () => named(await everyPage<{ id: string; name: string }>(this, 'clients.list', 'clients', { accountScope: true }))))];
      },
      async getPipelines(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        return choices(async () => named(((await callTool(this, 'pipelines.list', false, {}, sub(this))) as { pipelines: { id: string; name: string }[] }).pipelines));
      },
      async getStages(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        const pipelineId = text(this.getCurrentNodeParameter('pipelineId'));
        if (!pipelineId) return [];
        return choices(async () => named(((await callTool(this, 'pipelines.get', false, { id: pipelineId }, sub(this))) as { stages: { id: string; name: string }[] }).stages));
      },
      async getUsers(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        return choices(async () => named(await everyPage<{ id: string; name: string }>(this, 'users.list', 'users', sub(this))));
      },
      async getCalendars(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        return choices(async () => named(((await callTool(this, 'calendars.list', false, {}, sub(this))) as { calendars: { id: string; name: string }[] }).calendars));
      },
      async getTools(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        return [...(await commands(this, sub(this)))]
          .sort((a, b) => a.tool.localeCompare(b.tool))
          .map((c) => ({ name: `${c.tool}: ${c.title}`, value: c.tool, description: c.description }));
      },
    },
  };

  async execute(this: IExecuteFunctions): Promise<INodeExecutionData[][]> {
    const items = this.getInputData();
    const out: INodeExecutionData[] = [];
    for (let i = 0; i < items.length; i++) {
      try {
        const p: Param = (name, fallback) => this.getNodeParameter(name, i, fallback);
        const resource = text(p('resource'));
        const operation = text(p('operation'));
        let tool: string;
        let changes: boolean;
        let input: IDataObject;
        let list: string | undefined;
        if (resource === 'action') {
          tool = text(p('tool'));
          const command = (await commands(this, subAccountOf(p('subAccountId', '')))).find((c) => c.tool === tool);
          if (!command) throw new Error(`"${tool}" is not an action this key may call. Choose one from the list.`);
          changes = command.changes;
          input = objectOf(p('input', '{}'), 'Input');
        } else {
          const op = OPERATIONS[`${resource}.${operation}`];
          if (!op) throw new Error(`The operation "${operation}" is not known for ${resource}.`);
          ({ tool, changes, list } = op);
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
            rows.push(data);
            break;
          }
          rows.push(...((data[list] ?? []) as IDataObject[]));
          const cursor = data['cursor'];
          if (!returnAll || typeof cursor !== 'string' || cursor === '') break;
          page = { ...input, cursor };
        }
        for (const json of rows) out.push({ json, pairedItem: { item: i } });
      } catch (error) {
        if (!this.continueOnFail()) throw error;
        const code = (error as { code?: unknown }).code;
        out.push({ json: { error: (error as Error).message, ...(typeof code === 'string' ? { code } : {}) }, pairedItem: { item: i } });
      }
    }
    return [out];
  }
}
