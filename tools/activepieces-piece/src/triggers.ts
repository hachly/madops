// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { TriggerStrategy, createTrigger, type StaticPropsValue, type Store } from '@activepieces/pieces-framework';
import { MadopsError, callTool, deliverySignature, text, type Connection, type Json } from './api.ts';
import { connectionOf, madopsAuth } from './auth.ts';
import { calendar, subAccount } from './props.ts';
import { EVENTS, sampleOf, type MadopsEvent } from './events.ts';

interface Subscription {
  id: string;
  url: string;
}

interface Kept {
  subscriptionId: string;
  appId: string;
  signingSecret: string;
  subAccountId: string;
  url: string;
}

interface Hook {
  auth: { props: Connection };
  store: Store;
  webhookUrl: string;
}

const KEPT = 'madopsSubscription';

const inSub = (subAccountId: string) => ({ subAccountId });

async function unsubscribe(connection: Connection, id: string, subAccountId: string): Promise<void> {
  try {
    await callTool(connection, 'webhooks.subscriptions.delete', true, { id }, inSub(subAccountId));
  } catch (error) {
    if (!(error instanceof MadopsError && error.code === 'not_found')) throw error;
  }
}

async function removeOn(connection: Connection, url: string, subAccountId: string, known?: string): Promise<void> {
  const ids = new Set<string>(known ? [known] : []);
  const { subscriptions } = (await callTool(connection, 'webhooks.subscriptions.list', false, {}, inSub(subAccountId))) as { subscriptions: Subscription[] };
  for (const one of subscriptions) if (one.url === url) ids.add(one.id);
  for (const id of ids) await unsubscribe(connection, id, subAccountId);
}

const refused = (error: unknown): boolean => error instanceof MadopsError && (error.code === 'not_found' || error.code === 'forbidden');

async function removeKept(hook: Hook, subAccountId: string, turning: 'on' | 'off'): Promise<boolean> {
  const kept = await hook.store.get<Kept>(KEPT);
  if (!kept) return false;
  const connection = connectionOf(hook.auth);
  const { principal } = (await callTool(connection, 'session.get', false, {}, inSub(subAccountId))) as { principal?: { kind?: string; id?: string } };
  if (principal?.kind === 'app' && principal.id !== kept.appId) {
    if (turning === 'off') {
      throw new Error(
        `This trigger's subscription (${kept.subscriptionId}) was made with another API key, which madOps shows as App ${kept.appId}. Put that key back in the connection and turn the flow on and off again, or delete the subscription in madOps under Settings, Webhooks.`,
      );
    }
  } else {
    try {
      await removeOn(connection, kept.url, kept.subAccountId, kept.subscriptionId);
    } catch (error) {
      if (turning === 'off' || !refused(error)) throw error;
    }
  }
  await hook.store.delete(KEPT);
  return true;
}

async function subscribe(hook: Hook, event: string, subAccountId: string): Promise<void> {
  const connection = connectionOf(hook.auth);
  const url = hook.webhookUrl;
  await removeKept(hook, subAccountId, 'on');
  await removeOn(connection, url, subAccountId);
  const made = (await callTool(connection, 'webhooks.subscriptions.create', true, { events: [event], url }, inSub(subAccountId))) as {
    id: string;
    subscription: { appId: string };
    signingSecret: string;
  };
  try {
    await hook.store.put<Kept>(KEPT, { subscriptionId: made.id, appId: made.subscription.appId, signingSecret: made.signingSecret, subAccountId, url });
  } catch (error) {
    await unsubscribe(connection, made.id, subAccountId);
    throw error;
  }
}

const chosenSub = (auth: { props: Connection }, chosen: unknown): string => text(chosen) || text(auth.props.subAccountId);

interface Delivery {
  id: string;
  data?: Json;
}

const plain = { subAccountId: subAccount };
const onCalendar = { subAccountId: subAccount, calendarId: calendar };

function trigger<Props extends typeof plain | typeof onCalendar>(event: MadopsEvent, props: Props) {
  const subOf = (values: StaticPropsValue<Props>) => (values as Json)['subAccountId'];
  return createTrigger({
    auth: madopsAuth,
    name: event.value.replace(/[.-]/g, '_'),
    displayName: event.name,
    description: `${event.about} The key needs view in ${event.module}.`,
    props,
    type: TriggerStrategy.WEBHOOK,
    sampleData: sampleOf(event),
    onEnable: (context) => subscribe(context, event.value, chosenSub(context.auth, subOf(context.propsValue))),
    onDisable: async (context) => {
      const subAccountId = chosenSub(context.auth, subOf(context.propsValue));
      if (!(await removeKept(context, subAccountId, 'off'))) await removeOn(connectionOf(context.auth), context.webhookUrl, subAccountId);
    },
    run: async (context) => {
      const kept = await context.store.get<Kept>(KEPT);
      const raw = context.payload.rawBody;
      if (!kept || typeof raw !== 'string') return [];
      const signature = deliverySignature(kept.signingSecret, context.payload.headers, raw, Math.floor(Date.now() / 1000));
      if (signature === 'forged') return [];
      if (signature === 'late') throw new Error("This delivery's signature is from madOps but more than 5 minutes old, so it did not start the flow. Check this Activepieces's clock, and whether its queue is behind.");
      const body = JSON.parse(raw) as Delivery;
      const wanted = text((context.propsValue as Json)['calendarId']);
      if (wanted && body.data?.['calendarId'] !== wanted) return [];
      return [{ ...body, _dedupe_key: body.id }];
    },
  });
}

export const triggers = EVENTS.map((event) => trigger(event, event.module === 'Calendars' ? onCalendar : plain));
