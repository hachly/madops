// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { Property, type DropdownState } from '@activepieces/pieces-framework';
import { MadopsError, callTool, everyPage, text, type Connection } from './api.ts';
import { connectionOf, madopsAuth } from './auth.ts';

interface Named {
  id: string;
  name: string;
}

async function choices(auth: { props: Connection } | undefined, load: (connection: Connection) => Promise<Named[]>, none: string): Promise<DropdownState<string>> {
  if (!auth) return { disabled: true, placeholder: 'Connect madOps first', options: [] };
  let found: Named[] = [];
  try {
    found = await load(connectionOf(auth));
  } catch (error) {
    if (!(error instanceof MadopsError && (error.code === 'forbidden' || error.code === 'not_found'))) throw error;
  }
  return { disabled: false, ...(found.length === 0 ? { placeholder: none } : {}), options: found.map((one) => ({ label: one.name, value: one.id })) };
}

const inSubAccount = (value: unknown) => ({ subAccountId: text(value) });

export const subAccount = Property.Dropdown({
  auth: madopsAuth,
  displayName: 'Sub-account',
  description: "The connection's Sub-account, or the key's own, unless you choose one. A master key lists every Sub-account.",
  required: false,
  refreshers: [],
  options: ({ auth }) => choices(auth, (connection) => everyPage<Named>(connection, 'clients.list', 'clients', { accountScope: true }), "The connection's own"),
});

export const pipeline = Property.Dropdown({
  auth: madopsAuth,
  displayName: 'Pipeline',
  required: true,
  refreshers: ['subAccountId'],
  options: ({ auth, subAccountId }) =>
    choices(auth, async (connection) => ((await callTool(connection, 'pipelines.list', false, {}, inSubAccount(subAccountId))) as { pipelines: Named[] }).pipelines, 'No Pipelines the key can see'),
});

export const stage = Property.Dropdown({
  auth: madopsAuth,
  displayName: 'Stage',
  required: true,
  refreshers: ['subAccountId', 'pipelineId'],
  options: ({ auth, subAccountId, pipelineId }) => {
    const id = text(pipelineId);
    if (!id) return Promise.resolve({ disabled: true, placeholder: 'Choose a Pipeline first', options: [] });
    return choices(auth, async (connection) => ((await callTool(connection, 'pipelines.get', false, { id }, inSubAccount(subAccountId))) as { stages: Named[] }).stages, 'No stages the key can see');
  },
});

export const calendar = Property.Dropdown({
  auth: madopsAuth,
  displayName: 'Calendar',
  description: 'Start the flow only for appointments on this Calendar. Leave it empty for every Calendar.',
  required: false,
  refreshers: ['subAccountId'],
  options: ({ auth, subAccountId }) =>
    choices(auth, async (connection) => ((await callTool(connection, 'calendars.list', false, {}, inSubAccount(subAccountId))) as { calendars: Named[] }).calendars, 'No Calendars the key can see'),
});

export const approvalId = Property.ShortText({
  displayName: 'Approval ID',
  description: 'Carries on with a change that a person had to approve in madOps.',
  required: false,
});

export const operationId = Property.ShortText({
  displayName: 'Operation ID',
  description:
    'madOps acts once per Operation ID. Without one, the same input twice in one run of this step acts once, so in a loop that repeats an input, give something that differs, such as the item\'s ID.',
  required: false,
});
