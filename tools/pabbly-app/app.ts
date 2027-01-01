// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

export type Json = string | number | boolean | null | Json[] | { [key: string]: Json };

export interface Field {
  key: string;
  label: string;
  type: 'text' | 'password' | 'long text' | 'number' | 'dropdown';
  required: boolean;
  help: string;
  choices?: { label: string; value: string }[];
  list?: keyof typeof LISTS;
  neverBlank?: true;
}

export interface Request {
  method: 'GET' | 'POST';
  url: string;
  headers?: { [name: string]: string };
  body?: { [key: string]: Json };
}

export interface Output {
  path: string;
  label: string;
}

export interface Trigger {
  name: string;
  event: string;
  right: string;
  description: string;
  sample: Json;
  output: Output[];
}

export interface Action {
  name: string;
  description: string;
  right: string;
  fields: Field[];
  request: Request;
  sample: Json;
  output: Output[];
}

export const fill = (template: string, values: { [name: string]: string }): string =>
  template.replace(/\{\{(\w+)\}\}/g, (_, name: string) => {
    const value = values[name];
    if (value === undefined) throw new Error(`The definition uses {{${name}}}, which nothing gives.`);
    return value;
  });

export const API = 'https://api.chtly.com/api';

export const CONNECTION: Field[] = [
  {
    key: 'api_key',
    label: 'API Key',
    type: 'password',
    required: true,
    help: 'Make one in madOps under Settings, API keys, and give it the rights your steps need. Example: psk_...',
  },
  {
    key: 'sub_account_id',
    label: 'Sub-account ID',
    type: 'text',
    required: false,
    neverBlank: true,
    help: "Needed when the key reaches several Sub-accounts: the one to work in. Copy it from the Sub-account's settings. Example: 01890a5d-ac96-774b-bcce-b302099a8057",
  },
];

export const HEADERS = {
  Accept: 'application/json',
  Authorization: 'Bearer {{api_key}}',
  'Sub-Account-Id': '{{sub_account_id}}',
};

export const VALIDATOR: Request = { method: 'GET', url: `${API}/session/get` };

export const SUBSCRIBE: Request = {
  method: 'POST',
  url: `${API}/webhooks/subscriptions/create`,
  body: { events: ['{{event}}'], url: '{{webhook_url}}' },
};

export const UNSUBSCRIBE: Request = {
  method: 'POST',
  url: `${API}/webhooks/subscriptions/delete`,
  headers: { 'Operation-Id': '{{vendor}}.unsubscribe.{{webhook_id}}' },
  body: { id: '{{webhook_id}}' },
};

export const LISTS = {
  pipelines: { name: 'List Pipelines', request: { method: 'GET', url: `${API}/pipelines/list` }, items: 'data.pipelines', label: 'name', value: 'id', needs: null },
  stages: { name: 'List Stages', request: { method: 'GET', url: `${API}/pipelines/get?id={{pipeline_id}}` }, items: 'data.stages', label: 'name', value: 'id', needs: 'pipeline_id' },
  calendars: { name: 'List Calendars', request: { method: 'GET', url: `${API}/calendars/list` }, items: 'data.calendars', label: 'name', value: 'id', needs: null },
} as const satisfies { [name: string]: { name: string; request: Request; items: string; label: string; value: string; needs: string | null } };

const contactId = (help: string): Field => ({ key: 'contact_id', label: 'Contact ID', type: 'text', required: true, help: `${help} Take it from a madOps trigger or from Create or Update Contact. Example: 01890a5d-ac96-774b-bcce-b302099a8057` });

const OPERATION: Field = {
  key: 'operation_id',
  label: 'Operation ID',
  type: 'text',
  required: true,
  help: "Stops a retry from doing this twice. Map the unique ID of what started the workflow, then add a word for this step. Letters, digits, dots, colons, dashes and underscores only, up to 90. Example: 01890a5d-ac96-774b-bcce-b302099a8057-welcome",
};

export const EVENT: Output[] = [
  { path: 'id', label: 'Event ID' },
  { path: 'event', label: 'Event' },
  { path: 'occurredAt', label: 'Occurred At' },
  { path: 'subAccountId', label: 'Sub-account ID' },
];

const eventSample = (event: string, data: Json): Json => ({
  id: '01890a5d-ac96-774b-bcce-b302099a8057',
  event,
  version: '2026-11-01',
  occurredAt: '2026-12-01T10:00:00.000Z',
  subAccountId: '01890a5d-ac96-774b-bcce-b302099a8058',
  data,
});

const ID = '01890a5d-ac96-774b-bcce-b302099a8060';
const CONTACT = '01890a5d-ac96-774b-bcce-b302099a8061';

export const TRIGGERS: Trigger[] = [
  {
    name: 'New Contact',
    event: 'contact.created',
    right: 'view in Contacts',
    description: 'Starts when a Contact is added.',
    sample: eventSample('contact.created', { id: CONTACT, kind: 'contact', firstName: 'Ada', lastName: 'Example', email: 'ada@example.com', phone: '+12025550143', type: 'lead', source: 'webinar', fields: {} }),
    output: [
      { path: 'data.id', label: 'Contact ID' },
      { path: 'data.firstName', label: 'First Name' },
      { path: 'data.lastName', label: 'Last Name' },
      { path: 'data.email', label: 'Email' },
      { path: 'data.phone', label: 'Phone' },
      { path: 'data.source', label: 'Source' },
    ],
  },
  {
    name: 'Opportunity Stage Changed',
    event: 'opportunity.stage.changed',
    right: 'view in Opportunities',
    description: 'Starts when an Opportunity moves to another stage.',
    sample: eventSample('opportunity.stage.changed', {
      id: ID,
      kind: 'opportunity',
      name: 'Website for Ada',
      pipelineId: '01890a5d-ac96-774b-bcce-b302099a8062',
      stageId: '01890a5d-ac96-774b-bcce-b302099a8063',
      status: 'open',
      contactId: CONTACT,
      fields: {},
    }),
    output: [
      { path: 'data.id', label: 'Opportunity ID' },
      { path: 'data.name', label: 'Name' },
      { path: 'data.pipelineId', label: 'Pipeline ID' },
      { path: 'data.stageId', label: 'Stage ID' },
      { path: 'data.status', label: 'Status' },
      { path: 'data.contactId', label: 'Contact ID' },
    ],
  },
  {
    name: 'Message Received',
    event: 'message.received',
    right: 'view in Conversations',
    description: 'Starts when a Contact sends a message on any Channel.',
    sample: eventSample('message.received', {
      id: ID,
      kind: 'message',
      messageId: ID,
      conversationId: '01890a5d-ac96-774b-bcce-b302099a8064',
      contactId: CONTACT,
      channel: 'sms',
      channelAccountId: null,
      direction: 'inbound',
      subject: null,
      body: 'Is Friday still free?',
      attachments: 0,
      receivedAt: '2026-12-01T10:00:00.000Z',
    }),
    output: [
      { path: 'data.messageId', label: 'Message ID' },
      { path: 'data.conversationId', label: 'Conversation ID' },
      { path: 'data.contactId', label: 'Contact ID' },
      { path: 'data.channel', label: 'Channel' },
      { path: 'data.subject', label: 'Subject' },
      { path: 'data.body', label: 'Message' },
      { path: 'data.receivedAt', label: 'Received At' },
    ],
  },
  {
    name: 'Appointment Booked',
    event: 'appointment.booked',
    right: 'view in Calendars',
    description: 'Starts when an appointment is booked.',
    sample: eventSample('appointment.booked', {
      id: ID,
      kind: 'booking',
      title: 'Consultation',
      calendarId: '01890a5d-ac96-774b-bcce-b302099a8065',
      contactId: CONTACT,
      start: '2026-12-04T15:00:00.000Z',
      end: '2026-12-04T15:30:00.000Z',
      status: 'booked',
      fields: {},
    }),
    output: [
      { path: 'data.id', label: 'Appointment ID' },
      { path: 'data.title', label: 'Title' },
      { path: 'data.calendarId', label: 'Calendar ID' },
      { path: 'data.contactId', label: 'Contact ID' },
      { path: 'data.start', label: 'Start' },
      { path: 'data.end', label: 'End' },
      { path: 'data.status', label: 'Status' },
    ],
  },
  {
    name: 'Form Submitted',
    event: 'form.submitted',
    right: 'view in Sites',
    description: 'Starts when someone sends in a form.',
    sample: eventSample('form.submitted', {
      id: ID,
      kind: 'form-submission',
      submissionId: ID,
      formId: '01890a5d-ac96-774b-bcce-b302099a8066',
      formKind: 'form',
      contactId: CONTACT,
      page: 'https://www.example.com/contact',
      submittedAt: '2026-12-01T10:00:00.000Z',
      answers: { firstName: 'Ada', email: 'ada@example.com' },
    }),
    output: [
      { path: 'data.submissionId', label: 'Submission ID' },
      { path: 'data.formId', label: 'Form ID' },
      { path: 'data.contactId', label: 'Contact ID' },
      { path: 'data.page', label: 'Page' },
      { path: 'data.answers', label: 'Answers' },
      { path: 'data.submittedAt', label: 'Submitted At' },
    ],
  },
];

const change = (tool: string): Pick<Request, 'method' | 'url' | 'headers'> => ({
  method: 'POST',
  url: `${API}/${tool.split('.').join('/')}`,
  headers: { 'Operation-Id': `{{vendor}}.${tool}.{{operation_id}}` },
});

export const ACTIONS: Action[] = [
  {
    name: 'Create or Update Contact',
    description: 'Updates the Contact with this email or phone, or adds one when there is none.',
    right: 'create in Contacts',
    fields: [
      { key: 'email', label: 'Email', type: 'text', required: false, help: 'Give an email, a phone or both: madOps finds the Contact by them. Example: ada@example.com' },
      { key: 'phone', label: 'Phone', type: 'text', required: false, help: "With its country code; without one, the Sub-account's country is used. Example: +12025550143" },
      { key: 'first_name', label: 'First Name', type: 'text', required: false, help: 'Left as it is when empty. Example: Ada' },
      { key: 'last_name', label: 'Last Name', type: 'text', required: false, help: 'Left as it is when empty. Example: Example' },
      { key: 'company_name', label: 'Company Name', type: 'text', required: false, help: 'Left as it is when empty. Example: Example Bakery' },
      { key: 'source', label: 'Source', type: 'text', required: false, help: 'Where the Contact came from. Example: webinar' },
      OPERATION,
    ],
    request: {
      ...change('contacts.upsert'),
      body: { email: '{{email}}', phone: '{{phone}}', firstName: '{{first_name}}', lastName: '{{last_name}}', companyName: '{{company_name}}', source: '{{source}}' },
    },
    sample: { data: { result: 'created', contact: { id: CONTACT, firstName: 'Ada', lastName: 'Example', email: 'ada@example.com', phone: '+12025550143' }, skipped: [] } },
    output: [
      { path: 'data.contact.id', label: 'Contact ID' },
      { path: 'data.result', label: 'Result (created or updated)' },
      { path: 'data.contact.email', label: 'Email' },
      { path: 'data.contact.phone', label: 'Phone' },
    ],
  },
  {
    name: 'Add Tag',
    description: 'Adds one tag to a Contact.',
    right: 'edit in Contacts',
    fields: [contactId('The Contact to tag.'), { key: 'tag', label: 'Tag', type: 'text', required: true, help: 'One tag. A new one is added to your tags. Example: vip' }, OPERATION],
    request: { ...change('records.tags.add'), body: { recordId: '{{contact_id}}', tags: ['{{tag}}'] } },
    sample: { data: { recordId: CONTACT, tags: [{ id: ID, name: 'vip' }] } },
    output: [
      { path: 'data.recordId', label: 'Contact ID' },
      { path: 'data.tags', label: 'Tags' },
    ],
  },
  {
    name: 'Add Note',
    description: 'Adds a note to a Contact.',
    right: 'create in Notes',
    fields: [contactId('The Contact the note is about.'), { key: 'note', label: 'Note', type: 'long text', required: true, help: 'The text of the note. Example: Asked for a quote by phone.' }, OPERATION],
    request: { ...change('records.notes.create'), body: { recordIds: ['{{contact_id}}'], body: '{{note}}' } },
    sample: { data: { id: ID, recordIds: [CONTACT], body: 'Asked for a quote by phone.' } },
    output: [
      { path: 'data.id', label: 'Note ID' },
      { path: 'data.body', label: 'Note' },
    ],
  },
  {
    name: 'Create Task',
    description: 'Adds a Task about a Contact.',
    right: 'create in Tasks',
    fields: [
      { key: 'title', label: 'Title', type: 'text', required: true, help: 'What has to be done. Example: Call Ada back' },
      contactId('The Contact the Task is about.'),
      { key: 'description', label: 'Description', type: 'long text', required: false, help: 'More about the Task. Example: Ada prefers mornings.' },
      { key: 'due_at', label: 'Due At', type: 'text', required: false, neverBlank: true, help: 'Date and time in UTC, ending in Z. Example: 2027-01-15T09:00:00Z' },
      OPERATION,
    ],
    request: { ...change('tasks.create'), body: { title: '{{title}}', recordIds: ['{{contact_id}}'], description: '{{description}}', dueAt: '{{due_at}}' } },
    sample: { data: { id: ID, title: 'Call Ada back', dueAt: '2027-01-15T09:00:00.000Z' } },
    output: [
      { path: 'data.id', label: 'Task ID' },
      { path: 'data.title', label: 'Title' },
      { path: 'data.dueAt', label: 'Due At' },
    ],
  },
  {
    name: 'Create Opportunity',
    description: 'Adds an Opportunity for a Contact.',
    right: 'create in Opportunities, and view for the lists',
    fields: [
      { key: 'name', label: 'Name', type: 'text', required: true, help: 'What the Opportunity is called. Example: Website for Ada' },
      contactId('The Contact it is for.'),
      { key: 'pipeline_id', label: 'Pipeline', type: 'dropdown', required: true, list: 'pipelines', help: 'The pipeline to add it to. Example: Sales' },
      { key: 'stage_id', label: 'Stage', type: 'dropdown', required: true, list: 'stages', help: 'The stage it starts in. Choose the pipeline first. Example: New lead' },
      { key: 'value', label: 'Value', type: 'number', required: false, neverBlank: true, help: "A plain number in the Sub-account's currency. Example: 750.50" },
      OPERATION,
    ],
    request: { ...change('opportunities.create'), body: { name: '{{name}}', contactId: '{{contact_id}}', pipelineId: '{{pipeline_id}}', stageId: '{{stage_id}}', value: { amount: '{{value:number}}' } } },
    sample: {
      data: { id: ID, name: 'Website for Ada', pipelineId: '01890a5d-ac96-774b-bcce-b302099a8062', stageId: '01890a5d-ac96-774b-bcce-b302099a8063', status: 'open', contactId: CONTACT },
    },
    output: [
      { path: 'data.id', label: 'Opportunity ID' },
      { path: 'data.name', label: 'Name' },
      { path: 'data.stageId', label: 'Stage ID' },
      { path: 'data.status', label: 'Status' },
    ],
  },
  {
    name: 'Send Message',
    description: "Sends a Contact a text or an email. A message their consent doesn't allow is kept as blocked and not sent.",
    right: 'send in Conversations',
    fields: [
      contactId('The Contact to write to.'),
      {
        key: 'channel',
        label: 'Channel',
        type: 'dropdown',
        required: true,
        help: 'How to send it. Texts may be charged to the Wallet. Example: SMS',
        choices: [
          { label: 'SMS', value: 'sms' },
          { label: 'Email', value: 'email' },
        ],
      },
      { key: 'subject', label: 'Subject', type: 'text', required: false, help: 'An email needs one, unless it goes on with an earlier email. Leave it empty for a text. Example: Your appointment' },
      { key: 'message', label: 'Message', type: 'long text', required: true, help: 'The text to send. Example: See you on Friday at 3 pm.' },
      OPERATION,
    ],
    request: { ...change('conversations.send'), body: { contactId: '{{contact_id}}', channel: '{{channel}}', subject: '{{subject}}', body: '{{message}}' } },
    sample: { data: { id: ID, conversationId: '01890a5d-ac96-774b-bcce-b302099a8064', contactId: CONTACT, channel: 'sms', status: 'queued', statusDetail: null } },
    output: [
      { path: 'data.id', label: 'Message ID' },
      { path: 'data.conversationId', label: 'Conversation ID' },
      { path: 'data.status', label: 'Status' },
      { path: 'data.statusDetail', label: 'Status Detail' },
    ],
  },
];
