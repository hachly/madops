// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { createHash } from 'node:crypto';
import {
  NodeConnectionTypes,
  NodeOperationError,
  type IDataObject,
  type IHookFunctions,
  type ILoadOptionsFunctions,
  type INodePropertyOptions,
  type INodeType,
  type INodeTypeDescription,
  type IWebhookFunctions,
  type IWebhookResponseData,
} from 'n8n-workflow';
import { CREDENTIAL, MadopsError, callTool, deliveryIsSigned, nodeErrorOf, subAccountChoices, subAccountOf } from './api.ts';

const EVENTS: { value: string; name: string; description: string }[] = [
  { value: 'contact.created', name: 'Contact Created', description: 'Needs view in Contacts' },
  { value: 'contact.updated', name: 'Contact Updated', description: 'Needs view in Contacts' },
  { value: 'contact.deleted', name: 'Contact Deleted', description: 'Needs view in Contacts' },
  { value: 'opportunity.created', name: 'Opportunity Created', description: 'Needs view in Opportunities' },
  { value: 'opportunity.stage.changed', name: 'Opportunity Stage Changed', description: 'Needs view in Opportunities' },
  { value: 'task.created', name: 'Task Created', description: 'Needs view in Tasks' },
  { value: 'task.completed', name: 'Task Completed', description: 'Needs view in Tasks' },
  { value: 'message.received', name: 'Message Received', description: 'Needs view in Conversations' },
  { value: 'message.sent', name: 'Message Sent', description: 'Needs view in Conversations' },
  { value: 'appointment.booked', name: 'Appointment Booked', description: 'Needs view in Calendars' },
  { value: 'appointment.cancelled', name: 'Appointment Cancelled', description: 'Needs view in Calendars' },
  { value: 'appointment.rescheduled', name: 'Appointment Rescheduled', description: 'Needs view in Calendars' },
  { value: 'appointment.status-changed', name: 'Appointment Status Changed', description: 'Needs view in Calendars' },
  { value: 'invoice.paid', name: 'Invoice Paid', description: 'Needs view in Payments' },
  { value: 'payment.received', name: 'Payment Received', description: 'Needs view in Payments' },
  { value: 'form.submitted', name: 'Form Submitted', description: 'Needs view in Sites' },
];

interface Subscription {
  id: string;
  url: string;
  events: string[];
  status: string;
}

interface Kept {
  subscriptionId?: string;
  appId?: string;
  owner?: string;
  signingSecret?: string;
  subAccountId?: string;
  url?: string;
}

const ownerOf = (ctx: IHookFunctions): string =>
  createHash('sha256').update([ctx.getInstanceId(), ctx.getWorkflow().id ?? '', ctx.getNode().id].join('\n')).digest('hex').slice(0, 24);

function addressOf(ctx: IHookFunctions): string {
  const url = ctx.getNodeWebhookUrl('default');
  if (!url) throw new NodeOperationError(ctx.getNode(), 'n8n gave this trigger no address', { description: "Set n8n's WEBHOOK_URL to the https:// address it is reached at, then activate the workflow again." });
  return `${url}${url.includes('?') ? '&' : '?'}madopsOwner=${ownerOf(ctx)}`;
}

const ownsKept = (ctx: IHookFunctions, kept: Kept): boolean => kept.owner !== undefined && kept.owner === ownerOf(ctx);

const sameEvents = (a: readonly string[], b: readonly string[]): boolean => a.length === b.length && [...a].sort().every((e, n) => e === [...b].sort()[n]);

async function subAccountFor(ctx: IHookFunctions): Promise<{ subAccountId?: string }> {
  const own = subAccountOf(ctx.getNodeParameter('subAccountId', ''));
  return own.subAccountId ? own : subAccountOf((await ctx.getCredentials(CREDENTIAL))['subAccountId']);
}

async function settings(ctx: IHookFunctions): Promise<{ url: string; events: string[]; sub: { subAccountId?: string } }> {
  const url = addressOf(ctx);
  const events = ctx.getNodeParameter('events', []) as string[];
  if (events.length === 0) throw new NodeOperationError(ctx.getNode(), 'No events are chosen', { description: "Choose at least one under 'Events'." });
  return { url, events, sub: await subAccountFor(ctx) };
}

async function subscriptions(ctx: IHookFunctions, sub: { subAccountId?: string }): Promise<Subscription[]> {
  return ((await callTool(ctx, 'webhooks.subscriptions.list', false, {}, sub)) as { subscriptions: Subscription[] }).subscriptions;
}

async function unsubscribe(ctx: IHookFunctions, id: string, sub: { subAccountId?: string }): Promise<void> {
  try {
    await callTool(ctx, 'webhooks.subscriptions.delete', true, { id }, sub);
  } catch (error) {
    if (!(error instanceof MadopsError && error.code === 'not_found')) throw nodeErrorOf(ctx.getNode(), error);
  }
}

async function removeKept(ctx: IHookFunctions, kept: Kept, onOtherKey: 'stop' | 'forget'): Promise<void> {
  if (!ownsKept(ctx, kept)) {
    forget(kept);
    return;
  }
  const sub = subAccountOf(kept.subAccountId ?? '');
  if (kept.appId) {
    const me = ((await callTool(ctx, 'session.get', false, {}, sub)) as { principal?: { kind?: string; id?: string } }).principal;
    if (me?.kind === 'app' && me.id !== kept.appId) {
      if (onOtherKey === 'stop') {
        throw new NodeOperationError(ctx.getNode(), `This trigger's subscription (${kept.subscriptionId ?? ''}) was made with another API key, which madOps shows as App ${kept.appId}`, {
          description: 'Put that key back in the credential and deactivate again, or delete the subscription in madOps under Settings, Webhooks.',
        });
      }
      forget(kept);
      return;
    }
  }
  const ids = new Set<string>(kept.subscriptionId ? [kept.subscriptionId] : []);
  for (const s of await subscriptions(ctx, sub)) if (s.url === kept.url) ids.add(s.id);
  for (const id of ids) await unsubscribe(ctx, id, sub);
  forget(kept);
}

function forget(kept: Kept): void {
  delete kept.subscriptionId;
  delete kept.appId;
  delete kept.owner;
  delete kept.signingSecret;
  delete kept.subAccountId;
  delete kept.url;
}

export class MadopsTrigger implements INodeType {
  description: INodeTypeDescription = {
    displayName: 'madOps Trigger',
    name: 'madopsTrigger',
    icon: { light: 'file:madops.svg', dark: 'file:madops.dark.svg' },
    group: ['trigger'],
    version: 1,
    subtitle: '={{$parameter["events"].join(", ")}}',
    description: 'Starts the workflow when something happens in madOps, such as a new Contact or a booked appointment',
    defaults: { name: 'madOps Trigger' },
    inputs: [],
    outputs: [NodeConnectionTypes.Main],
    credentials: [{ name: CREDENTIAL, required: true }],
    webhooks: [{ name: 'default', httpMethod: 'POST', responseMode: 'onReceived', path: 'webhook' }],
    properties: [
      {
        displayName: 'Sub-Account Name or ID',
        name: 'subAccountId',
        type: 'options',
        typeOptions: { loadOptionsMethod: 'getSubAccounts' },
        default: '',
        description:
          'The Sub-account whose events start the workflow. Leave it on Default for the one the credential names, or the key was made for. A master key lists every Sub-account. Choose from the list, or specify an ID using an <a href="https://docs.n8n.io/code/expressions/">expression</a>.',
      },
      {
        displayName: 'Events',
        name: 'events',
        type: 'multiOptions',
        required: true,
        default: [],
        options: EVENTS,
        description: 'The events that start the workflow. The key needs view in the module of each event.',
      },
    ],
  };

  methods = {
    loadOptions: {
      getSubAccounts(this: ILoadOptionsFunctions): Promise<INodePropertyOptions[]> {
        return subAccountChoices(this);
      },
    },
  };

  webhookMethods = {
    default: {
      async checkExists(this: IHookFunctions): Promise<boolean> {
        const kept = this.getWorkflowStaticData('node') as Kept;
        const { url, events, sub } = await settings(this);
        if (!kept.subscriptionId || !kept.signingSecret || !ownsKept(this, kept) || kept.url !== url || (kept.subAccountId ?? '') !== (sub.subAccountId ?? '')) return false;
        const found = (await subscriptions(this, sub)).find((s) => s.id === kept.subscriptionId);
        return found !== undefined && found.url === url && found.status === 'active' && sameEvents(found.events, events);
      },

      async create(this: IHookFunctions): Promise<boolean> {
        const kept = this.getWorkflowStaticData('node') as Kept;
        const { url, events, sub } = await settings(this);
        if (kept.subscriptionId) await removeKept(this, kept, 'forget');
        for (const old of (await subscriptions(this, sub)).filter((s) => s.url === url)) await unsubscribe(this, old.id, sub);
        const made = (await callTool(this, 'webhooks.subscriptions.create', true, { events, url }, sub)) as { id: string; subscription: { appId: string }; signingSecret: string };
        kept.subscriptionId = made.id;
        kept.appId = made.subscription.appId;
        kept.owner = ownerOf(this);
        kept.signingSecret = made.signingSecret;
        kept.url = url;
        if (sub.subAccountId) kept.subAccountId = sub.subAccountId;
        else delete kept.subAccountId;
        return true;
      },

      async delete(this: IHookFunctions): Promise<boolean> {
        const kept = this.getWorkflowStaticData('node') as Kept;
        const url = addressOf(this);
        if (kept.subscriptionId) await removeKept(this, kept, 'stop');
        const sub = await subAccountFor(this);
        for (const s of await subscriptions(this, sub)) if (s.url === url) await unsubscribe(this, s.id, sub);
        return true;
      },
    },
  };

  webhook(this: IWebhookFunctions): Promise<IWebhookResponseData> {
    const kept = this.getWorkflowStaticData('node') as Kept;
    const request = this.getRequestObject() as unknown as { headers: { [name: string]: string | string[] | undefined }; rawBody?: Buffer };
    const raw = request.rawBody;
    if (!kept.signingSecret || !raw || !deliveryIsSigned(kept.signingSecret, request.headers, raw, Math.floor(Date.now() / 1000))) {
      const response = this.getResponseObject() as unknown as { status(code: number): { json(body: unknown): void } };
      response.status(401).json({ error: 'The delivery is not signed by madOps for this trigger.' });
      return Promise.resolve({ noWebhookResponse: true });
    }
    const body = JSON.parse(raw.toString('utf8')) as IDataObject;
    return Promise.resolve({ workflowData: [[{ json: body }]] });
  }
}
