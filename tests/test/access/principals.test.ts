// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { newId, type TenantContext } from '@mados/shared';
import { defineTool, type AnyTool, type PrincipalKind } from '@mados/tools';
import * as z from 'zod';
import { boot, defaultTools, type Harness, type Outcome, type ToolDeps } from '../../src/index.ts';
import { FORBIDDEN, NOT_FOUND } from './support.ts';

const EVERYONE: readonly PrincipalKind[] = [
  'user',
  'connected-assistant',
  'in-app-assistant',
  'routine',
  'workflow-ai-step',
  'workflow',
  'app',
  'live-ai-agent',
  'operator',
  'import',
  'member',
  'visitor',
];
const NOT_VISITORS = EVERYONE.filter((kind) => kind !== 'visitor');
const NO_LIVE_AGENT = EVERYONE.filter((kind) => kind !== 'live-ai-agent');

const Done = z.object({ done: z.boolean() });
const Contact = z.object({ contactId: z.uuid() });
const CONTACT = { contactId: '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b' };

function tool(
  name: string,
  permission: AnyTool['permission'],
  more: Partial<Pick<AnyTool, 'actionClass' | 'principals' | 'scope' | 'sensitive' | 'spends' | 'tables' | 'undo'>> = {},
): AnyTool {
  const actionClass = more.actionClass ?? 'irreversible';
  return defineTool({
    name,
    title: name,
    description: `Fixture for ${name}.`,
    input: Contact,
    output: Done,
    scope: more.scope ?? 'sub-account',
    tables: more.tables ?? (actionClass === 'read' ? [] : ['fixture']),
    actionClass,
    undo: more.undo ?? { none: 'A fixture.' },
    caps: {},
    spends: more.spends ?? false,
    permission,
    principals: more.principals ?? NOT_VISITORS,
    sensitive: more.sensitive ?? false,
    consent: false,
    exposure: 'all',
    copy: { snapshots: 'not-applicable', sharedItems: 'not-applicable' },
    examples: [CONTACT],
    mcp: { core: true },
    handler: (_input, context) => {
      if (actionClass !== 'read') context.activity.event({ type: `${name}.done`, schemaVersion: 1, data: {} });
      return Promise.resolve({ done: true });
    },
  });
}

const TOOLS = (deps: ToolDeps): AnyTool[] => [
  ...defaultTools(deps),
  tool('payments.refund', { module: 'payments', action: 'refund' }, { actionClass: 'compensatable' }),
  tool('payments.charge', { module: 'payments', action: 'create' }, { spends: { estimate: () => ({ amountMicros: 5_000_000, currency: 'USD', description: 'A charge' }) } }),
  tool('pages.publish', { module: 'pages', action: 'publish' }),
  tool('conversations.post', { module: 'conversations', action: 'send' }),
  tool('conversations.log', { module: 'conversations', action: 'create' }, { actionClass: 'compensatable' }),
  tool('contacts.peek', { module: 'contacts', action: 'view' }, { actionClass: 'read' }),
  tool('contacts.edit', { module: 'contacts', action: 'edit' }, { actionClass: 'compensatable' }),
  tool('contacts.remove', { module: 'contacts', action: 'delete' }, { actionClass: 'compensatable' }),
  tool('contacts.export', { module: 'contacts', action: 'export' }, { actionClass: 'read', sensitive: { kind: 'bulk-export' }, principals: NO_LIVE_AGENT.filter((k) => k !== 'visitor') }),
  tool('forms.get', { module: 'forms', action: 'view' }, { actionClass: 'read', principals: EVERYONE }),
  tool('forms.submit', { module: 'forms', action: 'create' }, { actionClass: 'compensatable', principals: EVERYONE }),
  tool('forms.list', { module: 'forms', action: 'view' }, { actionClass: 'read', principals: EVERYONE, scope: 'either' }),
  tool('bookings.cancel', { module: 'bookings', action: 'edit' }, { actionClass: 'compensatable', principals: EVERYONE }),
  tool('conversations.reply', { module: 'conversations', action: 'send' }, { principals: EVERYONE }),
  tool('contacts.configure', { module: 'contacts', action: 'manage-settings' }, { actionClass: 'compensatable' }),
  tool('contacts.overwrite', { module: 'contacts', action: 'edit' }, { actionClass: 'compensatable', sensitive: { kind: 'permanent' }, principals: NO_LIVE_AGENT.filter((k) => k !== 'visitor') }),
  tool('workflows.begin', { module: 'workflows', action: 'edit' }),
];

let h: Harness;
let harbor: string;
let birch: string;
beforeAll(async () => {
  h = await boot({ tools: TOOLS });
  birch = h.world.subAccount('Birch').id;
  harbor = h.world.account('Harbor').id;
});

afterAll(async () => {
  await h.close();
});


const APPROVAL_REQUIRED = { ok: false, error: { code: 'approval_required' } } as const;

function approvalOf(outcome: Outcome): string {
  if (outcome.ok || outcome.error.code !== 'approval_required' || !outcome.error.approval) throw new Error(`expected approval_required, got ${JSON.stringify(outcome)}`);
  return outcome.error.approval.id;
}

const decide = (id: string) => h.as('Acme Admin', { subAccount: 'Acme' }).driver('rest').call('approvals.decide', { id, decision: 'approve' });

async function entriesFor(tool: string): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM activity_log WHERE account_id = $1 AND action = $2', [harbor, tool]);
  return Number(rows[0]?.n ?? 0);
}

describe('a visitor', () => {
  it('reaches no tool at all through the API without a token, on any surface', async () => {
    for (const driver of h.anonymous('Harbor Digital', 'Acme').drivers) {
      for (const name of ['forms.get', 'contacts.peek', 'notes.add']) {
        expect(await driver.call(name, name === 'notes.add' ? { body: 'x' } : CONTACT), `${driver.surface} ${name}`).toMatchObject({ ok: false, status: 401 });
      }
    }
  });
});

describe('a Connected assistant, end to end on MCP', () => {
  it('needs a person for a sensitive action, whatever its sponsor may do: a person approves, the exact call runs once, and a made-up approval id is refused', async () => {
    const assistant = h.assistant('Owner of Harbor', { subAccount: 'Acme' }).driver('mcp');
    for (const madeUp of ['approved-by-me', newId()]) {
      expect(await assistant.call('contacts.export', CONTACT, { approvalId: madeUp }), madeUp).toMatchObject(FORBIDDEN);
    }
    const asked = await assistant.call('contacts.export', CONTACT);
    expect(asked).toMatchObject(APPROVAL_REQUIRED);
    const approvalId = approvalOf(asked);
    expect(await assistant.call('contacts.export', CONTACT, { approvalId })).toMatchObject(APPROVAL_REQUIRED);
    expect(await decide(approvalId)).toMatchObject({ ok: true, data: { id: approvalId, status: 'approved' } });
    expect(await assistant.call('contacts.export', CONTACT, { approvalId })).toMatchObject({ ok: true, data: { done: true } });
    expect(await assistant.call('contacts.export', CONTACT, { approvalId })).toMatchObject(FORBIDDEN);
    expect(await assistant.call('contacts.export', CONTACT, { approvalId: newId() })).toMatchObject(FORBIDDEN);
  });

  it("refunds or publishes only when its sponsor's Role allows it, read at each call", async () => {
    const assistant = h.assistant('Kim', { subAccount: 'Acme' }).driver('mcp');
    expect(await assistant.call('payments.refund', CONTACT, { operationId: 'refund-allowed-0001' })).toMatchObject({ ok: true });
    const owner = await h.tenant('Owner of Harbor', null);
    const editor = await h.roles.create(owner, { name: 'Client editor', rights: { pages: ['view', 'create', 'edit'], payments: ['view'], contacts: ['view'] } });
    await h.roles.assign(owner, h.world.user('Kim').id, { roleId: editor.id ?? '' });
    expect(await assistant.call('payments.refund', CONTACT, { operationId: 'refund-refused-0001' })).toMatchObject(FORBIDDEN);
    expect(await assistant.call('pages.publish', CONTACT, { operationId: 'publish-refused-0001' })).toMatchObject(FORBIDDEN);
    expect(await assistant.call('contacts.peek', CONTACT)).toMatchObject({ ok: true });
  });

  it("needs a person to spend beyond its Grant's cap: a person approves, the exact charge runs once, and a made-up approval id is refused", async () => {
    const assistant = h.assistant('Sam', { subAccount: 'Acme', spendingLeftMicros: 1_000_000 }).driver('mcp');
    const charges = () => entriesFor('payments.charge');
    const before = await charges();
    expect(await assistant.call('payments.charge', CONTACT, { operationId: 'charge-made-up-0001', approvalId: newId() })).toMatchObject(FORBIDDEN);
    const asked = await assistant.call('payments.charge', CONTACT, { operationId: 'charge-over-cap-0001' });
    expect(asked).toMatchObject(APPROVAL_REQUIRED);
    const approvalId = approvalOf(asked);
    expect(await charges()).toBe(before);
    expect(await decide(approvalId)).toMatchObject({ ok: true, data: { status: 'approved', amount: { amountMicros: 5_000_000, currency: 'USD' } } });
    expect(await assistant.call('payments.charge', CONTACT, { operationId: 'charge-approved-0001', approvalId })).toMatchObject({ ok: true });
    expect(await charges()).toBe(before + 1);
    expect(await assistant.call('payments.charge', CONTACT, { operationId: 'charge-approved-0002', approvalId })).toMatchObject(FORBIDDEN);
    expect(await assistant.call('payments.charge', CONTACT, { operationId: 'charge-made-up-0002', approvalId: newId() })).toMatchObject(FORBIDDEN);
    expect(await charges()).toBe(before + 1);
  });

  it('acts only in the Sub-account its Grant names', async () => {
    const assistant = h.assistant('Owner of Harbor', { subAccount: 'Acme' });
    const birchContext: TenantContext = { accountId: harbor, subAccountId: birch, principal: assistant.principal, permissionVersion: (await h.tenant('Owner of Harbor', null)).permissionVersion };
    expect(await h.runtime.run('notes.add', { body: 'x' }, { tenant: birchContext, surface: 'mcp' })).toEqual({ ok: false, error: NOT_FOUND.error });
  });
});
