// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { Property, createAction, type ActionContext, type InputPropertyMap } from '@activepieces/pieces-framework';
import { addressOf, callTool, operationIdFor, send, text, type CallOptions, type Json } from './api.ts';
import { connectionOf, madopsAuth } from './auth.ts';
import { approvalId, operationId, pipeline, stage, subAccount } from './props.ts';

const words = (value: unknown): string => (typeof value === 'string' ? value : text(value));

const listOf = (value: unknown): string[] => (Array.isArray(value) ? value.map(text) : text(value).split(',')).map((one) => one.trim()).filter(Boolean);

const listIn = (value: unknown): string[] | undefined => {
  const all = listOf(value);
  return all.length > 0 ? all : undefined;
};

const filled = (fields: Json): Json => Object.fromEntries(Object.entries(fields).filter(([, value]) => value !== undefined && value !== ''));

function objectOf(value: unknown, name: string): Json | undefined {
  if (value === undefined || value === null || value === '') return undefined;
  const refusal = `${name} must be a JSON object, such as {"key": "value"}.`;
  let given: unknown = value;
  if (typeof value === 'string') {
    try {
      given = JSON.parse(value);
    } catch {
      throw new Error(refusal);
    }
  }
  if (given === null || typeof given !== 'object' || Array.isArray(given)) throw new Error(refusal);
  return Object.keys(given).length > 0 ? (given as Json) : undefined;
}

function numberOf(value: unknown, name: string): number | undefined {
  if (text(value) === '') return undefined;
  const number = Number(value);
  if (!Number.isFinite(number)) throw new Error(`${name} must be a number, such as 500 or 750.5.`);
  return number;
}

type Context = Pick<ActionContext<typeof madopsAuth>, 'auth' | 'run' | 'step' | 'flows'>;

function changeOptions(context: Context, target: string, values: Json, input: Json): CallOptions {
  const subAccountId = text(values['subAccountId']) || text(context.auth.props.subAccountId);
  return {
    subAccountId,
    approvalId: text(values['approvalId']),
    operationId: operationIdFor({ runId: context.run.id, flowId: context.flows.current.id, step: context.step.name }, target, subAccountId, input, text(values['operationId'])),
  };
}

interface Change<Props extends InputPropertyMap> {
  name: string;
  tool: string;
  displayName: string;
  description: string;
  props: Props;
  input: (values: Json) => Json;
}

function change<Props extends InputPropertyMap>({ name, tool, displayName, description, props, input }: Change<Props>) {
  return createAction({
    auth: madopsAuth,
    name,
    displayName,
    description,
    props: { subAccountId: subAccount, ...props, operationId, approvalId },
    run: async (context) => {
      const values = context.propsValue as Json;
      const made = input(values);
      return callTool(connectionOf(context.auth), tool, true, made, changeOptions(context, tool, values, made));
    },
  });
}

const customFields = Property.Json({ displayName: 'Custom Fields', description: 'Custom field values by their key, such as {"budget": 5000}', required: false });
const tags = (description: string) => Property.ShortText({ displayName: 'Tags', description, required: false });
const STATUSES = ['open', 'won', 'lost', 'abandoned'];

const upsertContact = change({
  name: 'upsert_contact',
  tool: 'contacts.upsert',
  displayName: 'Create or Update Contact',
  description: 'Updates the Contact holding the email or phone, or adds one when none does',
  props: {
    email: Property.ShortText({ displayName: 'Email', required: false }),
    phone: Property.ShortText({ displayName: 'Phone', description: "With its country code, such as +12025550143; without one, the Sub-account's country is taken", required: false }),
    firstName: Property.ShortText({ displayName: 'First Name', required: false }),
    lastName: Property.ShortText({ displayName: 'Last Name', required: false }),
    companyName: Property.ShortText({ displayName: 'Company Name', required: false }),
    city: Property.ShortText({ displayName: 'City', required: false }),
    type: Property.StaticDropdown({ displayName: 'Type', required: false, options: { options: [{ label: 'Lead', value: 'lead' }, { label: 'Customer', value: 'customer' }] } }),
    source: Property.ShortText({ displayName: 'Source', description: 'Where the Contact came from, such as "webinar" or "facebook-ad"', required: false }),
    timeZone: Property.ShortText({ displayName: 'Time Zone', description: 'Such as Europe/London', required: false }),
    dateOfBirth: Property.ShortText({ displayName: 'Date of Birth', description: 'As YYYY-MM-DD', required: false }),
    tags: tags('Comma-separated; added to the tags a Contact found has'),
    customFields,
  },
  input: (v) =>
    filled({
      firstName: text(v['firstName']),
      lastName: text(v['lastName']),
      email: text(v['email']),
      phone: text(v['phone']),
      companyName: text(v['companyName']),
      city: text(v['city']),
      type: text(v['type']),
      source: text(v['source']),
      timeZone: text(v['timeZone']),
      dateOfBirth: text(v['dateOfBirth']),
      tags: listIn(v['tags']),
      fields: objectOf(v['customFields'], 'Custom Fields'),
    }),
});

const getContact = createAction({
  auth: madopsAuth,
  name: 'get_contact',
  displayName: 'Get Contact',
  description: 'Reads one Contact',
  props: { subAccountId: subAccount, contactId: Property.ShortText({ displayName: 'Contact ID', required: true }) },
  run: ({ auth, propsValue }) => callTool(connectionOf(auth), 'contacts.get', false, { id: text(propsValue.contactId) }, { subAccountId: text(propsValue.subAccountId) }),
});

const addTags = change({
  name: 'add_tags',
  tool: 'records.tags.add',
  displayName: 'Add Tags',
  description: 'Adds tags to a Contact, keeping those it has',
  props: {
    contactId: Property.ShortText({ displayName: 'Contact ID', required: true }),
    tags: Property.ShortText({ displayName: 'Tags', description: 'Comma-separated tag names', required: true }),
  },
  input: (v) => ({ recordId: text(v['contactId']), tags: listOf(v['tags']) }),
});

const createNote = change({
  name: 'create_note',
  tool: 'records.notes.create',
  displayName: 'Create Note',
  description: 'Adds a note to a Contact or another Record',
  props: {
    recordId: Property.ShortText({ displayName: 'Record ID', description: 'The ID of the Contact, Opportunity or other Record', required: true }),
    body: Property.LongText({ displayName: 'Note', required: true }),
  },
  input: (v) => ({ recordIds: [text(v['recordId'])], body: words(v['body']) }),
});

const createTask = change({
  name: 'create_task',
  tool: 'tasks.create',
  displayName: 'Create Task',
  description: 'Creates a Task',
  props: {
    title: Property.ShortText({ displayName: 'Title', required: true }),
    description: Property.LongText({ displayName: 'Description', required: false }),
    dueAt: Property.DateTime({ displayName: 'Due', description: 'A date and time, such as 2027-01-15T09:00:00Z', required: false }),
    priority: Property.StaticDropdown({
      displayName: 'Priority',
      required: false,
      options: { options: [{ label: 'Low', value: 'low' }, { label: 'Normal', value: 'normal' }, { label: 'High', value: 'high' }, { label: 'Urgent', value: 'urgent' }] },
    }),
    assigneeIds: Property.ShortText({ displayName: 'Assignee IDs', description: 'Comma-separated User IDs', required: false }),
    recordIds: Property.ShortText({ displayName: 'Related Record IDs', description: 'Comma-separated IDs of the Contacts or other Records it is about', required: false }),
  },
  input: (v) =>
    filled({
      title: text(v['title']),
      description: words(v['description']),
      dueAt: text(v['dueAt']),
      priority: text(v['priority']),
      assigneeIds: listIn(v['assigneeIds']),
      recordIds: listIn(v['recordIds']),
    }),
});

const createOpportunity = change({
  name: 'create_opportunity',
  tool: 'opportunities.create',
  displayName: 'Create Opportunity',
  description: 'Creates an Opportunity in a Pipeline',
  props: {
    name: Property.ShortText({ displayName: 'Name', required: true }),
    pipelineId: pipeline,
    stageId: stage,
    contactId: Property.ShortText({ displayName: 'Contact ID', description: 'The Contact it is for', required: true }),
    value: Property.Number({ displayName: 'Value', description: "In the Sub-account's currency, such as 500 or 750.5", required: false }),
    status: Property.StaticDropdown({ displayName: 'Status', required: false, options: { options: STATUSES.map((s) => ({ label: `${s.charAt(0).toUpperCase()}${s.slice(1)}`, value: s })) } }),
    lostReason: Property.ShortText({ displayName: 'Lost Reason', description: "For a lost one: one of the Sub-account's lost reasons", required: false }),
    ownerId: Property.ShortText({ displayName: 'Owner ID', description: 'A User ID', required: false }),
    source: Property.ShortText({ displayName: 'Source', required: false }),
    expectedCloseDate: Property.ShortText({ displayName: 'Expected Close Date', description: 'As YYYY-MM-DD', required: false }),
    tags: tags('Comma-separated'),
    customFields,
  },
  input: (v) => {
    const amount = numberOf(v['value'], 'Value');
    return filled({
      name: text(v['name']),
      pipelineId: text(v['pipelineId']),
      stageId: text(v['stageId']),
      contactId: text(v['contactId']),
      value: amount === undefined ? undefined : { amount },
      status: text(v['status']),
      lostReason: text(v['lostReason']),
      ownerId: text(v['ownerId']),
      source: text(v['source']),
      expectedCloseDate: text(v['expectedCloseDate']),
      tags: listIn(v['tags']),
      fields: objectOf(v['customFields'], 'Custom Fields'),
    });
  },
});

const moveOpportunity = change({
  name: 'move_opportunity',
  tool: 'opportunities.move',
  displayName: 'Move Opportunity',
  description: 'Moves an Opportunity to a stage',
  props: { opportunityId: Property.ShortText({ displayName: 'Opportunity ID', required: true }), pipelineId: pipeline, stageId: stage },
  input: (v) => ({ id: text(v['opportunityId']), pipelineId: text(v['pipelineId']), stageId: text(v['stageId']) }),
});

const sendMessage = change({
  name: 'send_message',
  tool: 'conversations.send',
  displayName: 'Send Message',
  description: "Sends a Contact a message. It can't be undone and may be charged to the Wallet; one the Contact's consent doesn't allow is kept as blocked and not sent.",
  props: {
    contactId: Property.ShortText({ displayName: 'Contact ID', description: 'Give this or a Conversation ID', required: false }),
    conversationId: Property.ShortText({ displayName: 'Conversation ID', description: 'To answer in a conversation, such as the one of a message received', required: false }),
    channel: Property.StaticDropdown({
      displayName: 'Channel',
      description: 'The one the Contact last used, unless you choose one',
      required: false,
      options: {
        options: [
          { label: 'SMS', value: 'sms' },
          { label: 'Email', value: 'email' },
          { label: 'WhatsApp', value: 'whatsapp' },
          { label: 'Facebook', value: 'facebook' },
          { label: 'Instagram', value: 'instagram' },
          { label: 'Telegram', value: 'telegram' },
          { label: 'TikTok', value: 'tiktok' },
          { label: 'Live chat', value: 'live-chat' },
        ],
      },
    }),
    body: Property.LongText({ displayName: 'Message', required: true }),
    subject: Property.ShortText({ displayName: 'Subject', description: 'For an email', required: false }),
    html: Property.LongText({ displayName: 'HTML', description: 'For an email: its HTML, with Message as the plain text', required: false }),
    fromName: Property.ShortText({ displayName: 'From Name', description: 'For an email', required: false }),
    replyTo: Property.ShortText({ displayName: 'Reply To', description: 'For an email', required: false }),
  },
  input: (v) =>
    filled({
      contactId: text(v['contactId']),
      conversationId: text(v['conversationId']),
      channel: text(v['channel']),
      body: words(v['body']),
      subject: text(v['subject']),
      html: words(v['html']),
      fromName: text(v['fromName']),
      replyTo: text(v['replyTo']),
    }),
});

const customApiCall = createAction({
  auth: madopsAuth,
  name: 'custom_api_call',
  displayName: 'Custom API Call',
  description: "Calls any madOps action the key may use, on madOps's own address only",
  props: {
    subAccountId: subAccount,
    method: Property.StaticDropdown({
      displayName: 'Method',
      required: true,
      defaultValue: 'GET',
      options: { options: [{ label: 'GET (read)', value: 'GET' }, { label: 'POST (change)', value: 'POST' }] },
    }),
    path: Property.ShortText({ displayName: 'Path', description: "The action's path, such as /contacts/get. It is always on madOps's own address.", required: true }),
    query: Property.Object({ displayName: 'Query', description: 'The input of a GET', required: false }),
    body: Property.Json({ displayName: 'Body', description: 'The input of a POST, as a JSON object', required: false }),
    operationId,
    approvalId,
  },
  run: async (context) => {
    const { auth, propsValue } = context;
    const connection = connectionOf(auth);
    const url = addressOf(text(propsValue.path));
    const query = objectOf(propsValue.query, 'Query') ?? {};
    const body = objectOf(propsValue.body, 'Body');
    if (propsValue.method !== 'POST' && body) throw new Error('Give the input of a GET in Query, not in Body.');
    if (propsValue.method !== 'POST') return send(connection, url, false, query, { subAccountId: text(propsValue.subAccountId), approvalId: text(propsValue.approvalId) });
    if (url.search || Object.keys(query).length > 0) throw new Error('Give the input of a POST in Body, not in the path or Query.');
    const input = body ?? {};
    return send(connection, url, true, input, changeOptions(context, url.pathname, propsValue, input));
  },
});

export const actions = [upsertContact, getContact, addTags, createNote, createTask, createOpportunity, moveOpportunity, sendMessage, customApiCall];
