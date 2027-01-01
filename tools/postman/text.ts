// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

export type Json = string | number | boolean | null | Json[] | { [key: string]: Json };

export interface Asked {
  name: string;
  about: string;
  does: string;
  send?: { [key: string]: Json };
  operationId?: string;
  before?: { [variable: string]: string };
  keep?: { [variable: string]: string };
  check?: { [says: string]: string };
}

export interface McpAsked {
  name: string;
  about: string;
  path: string;
  open?: true;
  send: { [key: string]: Json };
  keep?: { [variable: string]: string };
  check: { [says: string]: string };
}

export interface Folder<Request> {
  name: string;
  about: string;
  requests: Request[];
}

export const NAME = 'madOps API';
export const CLOUD = 'https://api.chtly.com';
export const MCP = 'https://mcp.madops.ai';

export const ABOUT = `Try the madOps API with your own key. madOps is a CRM for agencies and small businesses: Contacts, conversations, calendars, Opportunities and workflows in one place.

**New here?** Open the **Start here** folder. It takes about two minutes.

This collection holds the requests people begin with. Everything you can do in madOps is an API action too: the whole list, with everything each action takes, is in the API file at \`https://app.madops.ai/api/openapi.json\`, which Postman can import.

## Good to know

- **Use a test Sub-account first.** These requests work on real data, and they add a Contact called Ada Example.
- **Your key stays yours.** It goes in the **madOps** environment, never in a request.
- **Safe to repeat.** Every change carries an \`Operation-Id\`. Send the same change again with the same id and you get the first answer back; nothing happens twice.
- **Answers** look like \`{ "data": …, "operation": … }\`. When something is refused you get \`{ "error": { "code", "message" } }\`, with the reason in plain words.
- **Values are passed along.** A request that adds or lists something keeps its id for the next one, so run a folder from top to bottom.`;

export const ENVIRONMENT = 'madOps';

export const YOURS = [
  { key: 'address', value: CLOUD, secret: false },
  { key: 'key', value: '', secret: true },
  { key: 'mcpToken', value: '', secret: true },
];

export const VARIABLES: { key: string; value: string; about: string }[] = [
  { key: 'subAccountId', value: '', about: 'The Sub-account to work in. "Check your key" fills it in when your key has only one.' },
  { key: 'webhookUrl', value: 'https://example.com/webhooks/madops', about: 'Where the Webhooks folder sends events: an https address of yours that accepts a POST.' },
  { key: 'mcpAddress', value: MCP, about: 'The MCP server. On your own server, use the address you open madOps at.' },
];

export const START: Folder<Asked> = {
  name: 'Start here',
  about: `Your first call in four steps.

### 1. Make a key

In madOps, open **Settings, API keys** and choose **New key**. Under **Start from**, pick **Work with Contacts, Opportunities and Tasks**, then create it. Copy the key: it is shown once.

### 2. Put it in Postman

Choose the **madOps** environment at the top right and open it. Paste the key as the value of \`key\`. If you host madOps yourself, put your own address in \`address\`.

Paste it as your own value, not as the one Postman shares with a team.

### 3. Send the four requests below, in order

You check the key, list your Contacts, add one, then send the same thing again.

### 4. See that nothing was added twice

The last answer says \`"replayed": true\` and has the same Contact id. A script can lose its connection and try again without making a mess.`,
  requests: [
    {
      name: '1. Check your key',
      about: 'Shows which Account and Sub-account your key works in. Start with this one: if it answers, everything is set up.\n\nIf it asks you for a Sub-account, your key can reach several. In madOps, open **Settings, Business profile** in the one you want, copy the Sub-account ID, and paste it into the collection variable `subAccountId`.',
      does: 'session.get',
      check: { 'The key works in one Sub-account (if not, fill in subAccountId)': "pm.expect(answer.data.subAccountId || pm.variables.get('subAccountId')).to.be.ok" },
      keep: { subAccountId: 'answer.data.subAccountId' },
    },
    {
      name: '2. List your Contacts',
      about: 'The newest Contacts first, two at a time. `count` says how many there are, and `cursor` fetches the next page.',
      does: 'contacts.list',
      send: { limit: 2 },
    },
    {
      name: '3. Add a Contact',
      about: 'Adds Ada Example, with an invented email. The `Operation-Id` is a name you choose for this one change; here Postman makes it up and remembers it for the next step.',
      does: 'contacts.create',
      send: { firstName: 'Ada', lastName: 'Example', email: '{{newEmail}}', companyName: 'Example Bakery', tags: ['postman'] },
      operationId: '{{operationId}}',
      before: { operationId: "pm.variables.replaceIn('{{$guid}}')", newEmail: '`ada.${Date.now()}@example.com`' },
      keep: { contactId: 'answer.data.id', firstAnswer: 'answer.data.id' },
    },
    {
      name: '4. Send it again',
      about: 'The same Contact with the same `Operation-Id`. madOps knows it has done this already: you get the first answer back, marked `"replayed": true`, and there is still one Ada.',
      does: 'contacts.create',
      send: { firstName: 'Ada', lastName: 'Example', email: '{{newEmail}}', companyName: 'Example Bakery', tags: ['postman'] },
      operationId: '{{operationId}}',
      check: {
        'It is the same Contact': "pm.expect(answer.data.id).to.eql(pm.variables.get('firstAnswer'))",
        'Nothing was added twice': 'pm.expect(answer.operation.replayed).to.eql(true)',
      },
    },
  ],
};

export const FOLDERS: Folder<Asked>[] = [
  {
    name: 'Contacts',
    about: 'The people a business knows. Most work starts by finding or adding a Contact, then using its id elsewhere.',
    requests: [
      {
        name: 'Add or update a Contact',
        about: 'Looks for a Contact with this email or phone. If there is one it is updated, otherwise a new one is added. The best choice for leads from a form or another app. Tags are added to the ones already there.',
        does: 'contacts.upsert',
        send: { firstName: 'Ada', lastName: 'Example', email: '{{newEmail}}', city: 'Leeds', source: 'website', tags: ['newsletter'] },
        before: { newEmail: "pm.variables.get('newEmail') || `ada.${Date.now()}@example.com`" },
        keep: { contactId: 'answer.data.contact.id' },
      },
      {
        name: 'Find a Contact by email',
        about: 'A filter is a list of conditions: a field, a comparison and a value. Use `all` when every condition must match, or `any` when one is enough.',
        does: 'contacts.list',
        send: { filter: { all: [{ field: 'email', op: 'is', value: '{{newEmail}}' }] }, limit: 2 },
      },
      { name: 'Read a Contact', about: 'Everything on one Contact: emails, phones, tags, owner and your own custom fields.', does: 'contacts.get', send: { id: '{{contactId}}' } },
      { name: 'Edit a Contact', about: 'Changes only the fields you send. The rest stays as it is.', does: 'contacts.update', send: { id: '{{contactId}}', type: 'customer', city: 'York' } },
      { name: 'Add a note', about: 'Adds a note to a Contact. It takes the ids of other Records too, such as an Opportunity.', does: 'records.notes.create', send: { recordIds: ['{{contactId}}'], body: 'Asked for a price list. Call back on Friday.' } },
    ],
  },
  {
    name: 'Companies',
    about: 'The organisations your Contacts work for.',
    requests: [
      {
        name: 'Add a Company',
        about: 'Only the name is required. Two Companies in a Sub-account cannot have the same `domain`.',
        does: 'companies.create',
        send: { name: 'Example Bakery', domain: '{{newDomain}}', city: 'Leeds' },
        before: { newDomain: '`bakery-${Date.now()}.example.com`' },
        keep: { companyId: 'answer.data.id' },
      },
      { name: 'List Companies', about: 'Your Companies, a page at a time, with how many Contacts each one has.', does: 'companies.list', send: { limit: 2 } },
      { name: 'Read a Company', about: 'One Company by its id.', does: 'companies.get', send: { id: '{{companyId}}' } },
      { name: 'Edit a Company', about: 'Changes only the fields you send. Send `null` to clear one.', does: 'companies.update', send: { id: '{{companyId}}', city: 'York', phone: '+442079460123' } },
    ],
  },
  {
    name: 'Opportunities',
    about: 'Deals, and the pipeline stages they move through. You need at least one pipeline with two stages; make it in madOps under **Opportunities**.',
    requests: [
      {
        name: 'List pipelines',
        about: 'Your pipelines and their stages, in order. The first pipeline and its first two stages are kept for the requests below.',
        does: 'pipelines.list',
        keep: { pipelineId: 'answer.data.pipelines[0]?.id', stageId: 'answer.data.pipelines[0]?.stages[0]?.id', nextStageId: 'answer.data.pipelines[0]?.stages[1]?.id' },
        check: { 'There is a pipeline with two stages': 'pm.expect(answer.data.pipelines[0]?.stages.length).to.be.above(1)' },
      },
      {
        name: 'Add an Opportunity',
        about: 'Puts a deal for Ada in the first stage. `amount` is in your own currency: 750.5 is 750 and a half pounds, dollars or euros.\n\nA Sub-account can limit each Contact to one open Opportunity in a pipeline. If this is refused for that reason, run **Start here** again for a new Contact.',
        does: 'opportunities.create',
        send: { name: 'New website', pipelineId: '{{pipelineId}}', stageId: '{{stageId}}', contactId: '{{contactId}}', value: { amount: 750.5 } },
        keep: { opportunityId: 'answer.data.id' },
      },
      { name: 'List Opportunities', about: 'The deals in one pipeline, with the count and total of each stage.', does: 'opportunities.list', send: { pipelineId: '{{pipelineId}}', limit: 2 } },
      { name: 'Move an Opportunity', about: 'Moves the deal to the next stage. Workflows that wait for this stage start.', does: 'opportunities.move', send: { id: '{{opportunityId}}', stageId: '{{nextStageId}}' } },
      { name: 'Mark an Opportunity won', about: 'The status is `open`, `won`, `lost` or `abandoned`.', does: 'opportunities.status.set', send: { id: '{{opportunityId}}', status: 'won' } },
    ],
  },
  {
    name: 'Tasks',
    about: 'Things to do, on their own or about a Contact.',
    requests: [
      {
        name: 'Add a Task',
        about: 'A Task about Ada, due in three days. Add `assigneeIds` to give it to someone; they get a Notification.',
        does: 'tasks.create',
        send: { title: 'Call Ada back', description: 'She prefers mornings.', recordIds: ['{{contactId}}'], dueAt: '{{inThreeDays}}', priority: 'high' },
        before: { inThreeDays: 'new Date(Date.now() + 3 * 86400000).toISOString()' },
        keep: { taskId: 'answer.data.id' },
      },
      { name: 'List Tasks', about: 'Your Tasks, a page at a time. Narrow them with `assigneeId`, `dueFrom` and `dueTo`.', does: 'tasks.list', send: { limit: 2 } },
      { name: 'Edit a Task', about: 'Changes only the fields you send.', does: 'tasks.update', send: { id: '{{taskId}}', priority: 'normal' } },
      { name: 'Complete a Task', about: 'Marks it done. A key needs `tasks.edit` for this too.', does: 'tasks.complete', send: { id: '{{taskId}}' } },
    ],
  },
  {
    name: 'Conversations',
    about: 'Messages to and from Contacts, on every Channel.\n\n**Send an email** really sends. Ada has an invented address at `example.com`, so nobody gets it, but put your own address on her first if you want to see it arrive.',
    requests: [
      {
        name: 'Send an email',
        about: 'Writes to a Contact. Use `"channel": "sms"` for a text message, or leave the Channel out to use the one they last wrote on. A message cannot be unsent, and it may be charged to your Wallet.\n\nLook at `status` in the answer: a message that your settings or the Contact\'s choices do not allow is kept as `blocked` and is not sent.',
        does: 'conversations.send',
        send: { contactId: '{{contactId}}', channel: 'email', subject: 'Your price list', body: 'Hi Ada, here is the price list you asked for.' },
        keep: { conversationId: 'answer.data.conversationId' },
      },
      { name: 'Open the inbox', about: 'Your conversations, the latest first, each with its last message and how many are unread.', does: 'conversations.list', send: { limit: 2 } },
      { name: 'Read a conversation', about: 'The messages in one conversation, the oldest first.', does: 'conversations.messages.list', send: { conversationId: '{{conversationId}}', limit: 5 } },
      { name: 'Close a conversation', about: 'Takes it out of the open conversations. It opens again when the Contact writes back.', does: 'conversations.update', send: { id: '{{conversationId}}', status: 'closed' } },
    ],
  },
  {
    name: 'Calendars',
    about: 'Free times and appointments. You need a Calendar with free time in the coming week; make it in madOps under **Calendars**.\n\nBooking sends Ada the Calendar\'s confirmation, and **Cancel an appointment** clears it again.',
    requests: [
      {
        name: 'List Calendars',
        about: 'Your Calendars and their options. The first one is kept for the requests below.',
        does: 'calendars.list',
        keep: { calendarId: 'answer.data.calendars[0]?.id' },
        check: { 'There is a Calendar': 'pm.expect(answer.data.calendars.length).to.be.above(0)' },
      },
      {
        name: 'Find free times',
        about: 'The times someone can book in the coming week. The first one is kept for the booking.',
        does: 'calendars.slots.list',
        send: { calendarId: '{{calendarId}}', from: '{{weekStart}}', to: '{{weekEnd}}' },
        before: { weekStart: 'new Date(Date.now() + 86400000).toISOString().slice(0, 10)', weekEnd: 'new Date(Date.now() + 7 * 86400000).toISOString().slice(0, 10)' },
        keep: { slotStart: 'answer.data.slots[0]?.start' },
        check: { 'There is a free time': 'pm.expect(answer.data.slots.length).to.be.above(0)' },
      },
      { name: 'Book an appointment', about: 'Books Ada at the free time you just found. If somebody took it in the meantime, this is refused and nothing is booked.', does: 'calendars.bookings.create', send: { calendarId: '{{calendarId}}', contactId: '{{contactId}}', start: '{{slotStart}}' }, keep: { appointmentId: 'answer.data.id' } },
      { name: 'List appointments', about: 'Coming appointments, the soonest first.', does: 'calendars.bookings.list', send: { limit: 2 } },
      { name: 'Cancel an appointment', about: 'Cancels the appointment you booked and frees the time.', does: 'calendars.bookings.cancel', send: { id: '{{appointmentId}}', reason: 'Trying the API' } },
    ],
  },
  {
    name: 'Workflows',
    about: 'Automations. You need a published workflow to add someone to it; make it in madOps under **Workflows**.\n\n**Add a Contact to a workflow** starts it for real, with whatever steps it has.',
    requests: [
      {
        name: 'List published workflows',
        about: 'The workflows that are live now. The first one is kept for the requests below.',
        does: 'workflows.list',
        send: { status: ['published'], limit: 2 },
        keep: { workflowId: 'answer.data.workflows[0]?.id' },
        check: { 'There is a published workflow': 'pm.expect(answer.data.workflows.length).to.be.above(0)' },
      },
      {
        name: 'Add a Contact to a workflow',
        about: 'Starts the workflow for Ada. Someone who is already in it is skipped, and `skipped` says why.',
        does: 'workflows.enrol',
        send: { workflowId: '{{workflowId}}', recordIds: ['{{contactId}}'] },
      },
      { name: 'See who is in a workflow', about: 'Everyone who entered this workflow, the latest first: where they are now and what they are waiting for.', does: 'workflows.enrollments.list', send: { workflowId: '{{workflowId}}', limit: 2 } },
    ],
  },
  {
    name: 'Webhooks',
    about: 'madOps tells your own server when something happens.\n\nPut an https address of yours in the collection variable `webhookUrl` first. The last request removes the webhook again.\n\nYour key needs the right to view what it hears about: `contacts.view` and `opportunities.view` here.',
    requests: [
      {
        name: 'Subscribe to events',
        about: 'From now on madOps posts these events to your address. The answer holds a `signingSecret`, shown once: use it to check that a delivery really comes from madOps. Deliveries are signed the [Standard Webhooks](https://www.standardwebhooks.com) way.',
        does: 'webhooks.subscriptions.create',
        send: { events: ['contact.updated', 'opportunity.stage.changed'], url: '{{webhookUrl}}' },
        keep: { webhookId: 'answer.data.id' },
      },
      { name: 'Make something happen', about: 'Edits Ada, which sends a `contact.updated` event to your address.', does: 'contacts.update', send: { id: '{{contactId}}', city: 'Hull' } },
      { name: 'See the deliveries', about: 'Each attempt to reach your address and what your server answered. It can take a few seconds to appear.', does: 'webhooks.deliveries.list', send: { subscriptionId: '{{webhookId}}', limit: 5 } },
      { name: 'List your webhooks', about: 'Every webhook in the Sub-account, and whether it is working.', does: 'webhooks.subscriptions.list' },
      { name: 'Remove a webhook', about: 'Stops the events to your address.', does: 'webhooks.subscriptions.delete', send: { id: '{{webhookId}}' } },
    ],
  },
];

const rpc = (id: number, method: string, params?: { [key: string]: Json }): { [key: string]: Json } => ({ jsonrpc: '2.0', id, method, ...(params ? { params } : {}) });
const TOOLS = '/mcp?tools=lean';
const WORKED = { 'It worked': 'pm.expect(answer.result?.isError ?? !answer.result).to.eql(false)' };

export const MCP_FOLDER: Folder<McpAsked> = {
  name: 'MCP server',
  about: `The same actions for AI assistants, over the [Model Context Protocol](https://modelcontextprotocol.io) at \`${MCP}\`.

To connect Claude, ChatGPT or another assistant you only need that address. This folder is for developers who want to see what goes over the wire.

**It signs in as you, not with an API key:**

1. Send **1. Register Postman**.
2. Open this folder's **Authorization** tab, choose **Get New Access Token**, enter the address you open madOps at, sign in, and choose what Postman may use.
3. Choose **Use Token**, then send the other requests.

On your own server, put the address you open madOps at in the collection variable \`mcpAddress\`.`,
  requests: [
    {
      name: '1. Register Postman',
      about: 'Tells the MCP server that Postman wants to sign you in, and keeps the client id it gives. Once is enough. It needs no sign-in.',
      path: '/oauth/mcp/register',
      open: true,
      send: { client_name: 'Postman', redirect_uris: ['https://oauth.pstmn.io/v1/callback'], grant_types: ['authorization_code', 'refresh_token'], token_endpoint_auth_method: 'none' },
      keep: { mcpClientId: 'answer.client_id' },
      check: { 'Postman has a client id': 'pm.expect(answer.client_id).to.be.a("string")' },
    },
    {
      name: '2. Say hello',
      about: 'The first message of every MCP connection. The server answers with its name and how it is meant to be used.',
      path: TOOLS,
      send: rpc(1, 'initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'Postman', version: '1.0.0' } }),
      check: WORKED,
    },
    {
      name: '3. List the tools',
      about: 'The everyday tools, each with what it takes. Take `?tools=lean` off the address and you get two tools instead, `search` and `execute`, with which an assistant writes code against every action.',
      path: TOOLS,
      send: rpc(2, 'tools/list'),
      check: { 'There are tools': 'pm.expect(answer.result.tools.length).to.be.above(0)' },
    },
    {
      name: '4. See what you may reach',
      about: 'Calls a tool: who you are signed in as, and the Sub-accounts you allowed.',
      path: TOOLS,
      send: rpc(3, 'tools/call', { name: 'session_get', arguments: {} }),
      check: WORKED,
    },
    {
      name: '5. List Contacts',
      about: 'The same action as in **Start here**, this time as a tool.',
      path: TOOLS,
      send: rpc(4, 'tools/call', { name: 'contacts_list', arguments: { limit: 2, sub_account: '{{subAccountId}}' } }),
      check: WORKED,
    },
  ],
};
