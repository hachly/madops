// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { newId, type TenantContext } from '@mados/shared';
import { indexTools, defineTool, type AnyTool, type Registry, type Surface } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import * as z from 'zod';
import { boot, type Harness, type Outcome } from '../src/index.ts';

const MINUTE = 60_000;
const HARBOR_OWNER = 'Owner of Harbor';
const JUNIPER_OWNER = 'Owner of Juniper';

const ELSEWHERE = "forbidden: An Operator takes this only in the install's own Account.";

const WRITE = 'fixture.operator-own.write';
const READ = 'fixture.operator-own.read';
const ANYWHERE = 'fixture.operator-own.anywhere';
const FLAGGED = [WRITE, READ, ANYWHERE] as const;
const OWN_WORK_CALL = 'fixture.own-work.call';

interface Reached {
  tool: string;
  accountId: string;
  subAccountId: string | null;
  principal: string;
}
const reached: Reached[] = [];

const Answer = z.object({ reached: z.literal(true) });
const BARE = {
  caps: {},
  spends: false,
  principals: ['operator', 'user'],
  sensitive: false,
  consent: false,
  exposure: 'all',
  copy: { snapshots: 'not-applicable', sharedItems: 'not-applicable' },
  tables: [],
  operatorOwn: true,
  input: z.object({}),
  output: Answer,
  examples: [{}],
} as const;
function note(tool: string, tenant: TenantContext): { reached: true } {
  reached.push({ tool, accountId: tenant.accountId, subAccountId: tenant.subAccountId, principal: `${tenant.principal.kind}:${tenant.principal.id}` });
  return { reached: true };
}
function flagged(registry: Registry): Registry {
  const write = defineTool({
    ...BARE,
    name: WRITE,
    title: 'A flagged write that checks nothing',
    description: 'Answers that it was reached. Holds no one anywhere.',
    scope: 'account',
    tables: ['platform_objects'],
    actionClass: 'irreversible',
    undo: { none: 'Nothing changes.' },
    permission: { module: 'settings', action: 'manage-settings' },
    handler: (_input, context) => {
      context.activity.keep();
      return Promise.resolve(note(WRITE, context.tenant));
    },
  });
  const read = defineTool({
    ...BARE,
    name: READ,
    title: 'A flagged read that checks nothing',
    description: 'Answers that it was reached. Holds no one anywhere.',
    scope: 'account',
    actionClass: 'read',
    undo: { none: 'A read changes nothing.' },
    permission: { module: 'settings', action: 'view' },
    handler: (_input, context) => Promise.resolve(note(READ, context.tenant)),
  });
  const anywhere = defineTool({
    ...BARE,
    name: ANYWHERE,
    title: 'A flagged read at either scope that checks nothing',
    description: 'Answers that it was reached. Holds no one anywhere.',
    scope: 'either',
    actionClass: 'read',
    undo: { none: 'A read changes nothing.' },
    permission: { module: 'settings', action: 'view' },
    handler: (_input, context) => Promise.resolve(note(ANYWHERE, context.tenant)),
  });
  const byName = registry.get('tools.call');
  if (!byName) throw new Error('tools.call is not registered');
  const ownWork: AnyTool = { ...byName, name: OWN_WORK_CALL, permission: { module: 'operations', action: 'view' } };
  return indexTools([...registry.tools, write, read, anywhere, ownWork]);
}

const said = (o: Outcome): string => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message}`);
function ok<T = Record<string, unknown>>(o: Outcome, what: string): T {
  if (!o.ok) throw new Error(`${what}: ${JSON.stringify(o.error)}`);
  return o.data as T;
}
type Call = (tool: string, input: unknown) => Promise<Outcome>;
async function each(call: Call, tools: readonly string[] = FLAGGED, wrap?: (tool: string) => [string, unknown]): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const tool of tools) {
    const before = reached.length;
    const [name, input] = wrap ? wrap(tool) : [tool, {}];
    const answer = said(await call(name, input));
    out[tool] = reached.length === before ? answer : `${answer}, and its handler ran`;
  }
  return out;
}
const all = (answer: string, tools: readonly string[] = FLAGGED): Record<string, string> => Object.fromEntries(tools.map((tool) => [tool, answer]));

describe('a flagged tool that checks nothing itself', () => {
  let h: Harness;
  beforeAll(async () => {
    h = await boot({ runtimeRegistry: flagged });
  }, 10 * MINUTE);
  afterAll(async () => {
    await h?.close();
  });

  function install() {
    const found = h.world.install;
    if (!found) throw new Error("this database holds no install's own Account");
    return found;
  }
  const as =
    (tenant: TenantContext, surface: Surface = 'web'): Call =>
    async (tool, input) =>
      (await h.runtime.run(tool, input, { tenant, surface, operationId: randomUUID() })) as Outcome;
  const operatorAt = (id: string, accountId: string, subAccountId: string | null): Call => as({ accountId, subAccountId, principal: { kind: 'operator', id }, permissionVersion: 1 });
  const operatorIn = (id: string, account: string, subAccount: string | null): Call => operatorAt(id, h.world.account(account).id, subAccount === null ? null : h.world.subAccount(subAccount).id);
  const staff = (id = `staff-${newId()}`): Call => operatorAt(id, install().accountId, null);

  async function approved(account: 'Harbor' | 'Juniper', subAccounts: readonly string[], scope: 'read' | 'read-write'): Promise<string> {
    const operator = h.operator(account, { approved: false });
    const request = ok<{ id: string }>(
      await operator.driver('internal').call('operator-access.request', { subAccountIds: subAccounts.map((name) => h.world.subAccount(name).id), scope, hours: 4, reason: 'Looking into a support request.' }),
      'an Operator asking for access',
    );
    ok(await h.as(account === 'Harbor' ? HARBOR_OWNER : JUNIPER_OWNER).driver('rest').call('operator-access.decide', { id: request.id, decision: 'approve' }), "the customer's Owner approving it");
    return operator.access.id;
  }

  it("an Operator in a customer's Account is refused each, with no approval and with every approval the customer can give, at Account scope and in a Sub-account, in the first-run Account and in another; no handler runs", async () => {
    const harbor = ['Acme', 'Birch', 'Cedar'] as const;
    const callers: [string, string, 'Harbor' | 'Juniper'][] = [
      ['no approval', h.operator('Harbor', { approved: false }).access.id, 'Harbor'],
      ['read access to Acme', await approved('Harbor', ['Acme'], 'read'), 'Harbor'],
      ['change access to Acme', await approved('Harbor', ['Acme'], 'read-write'), 'Harbor'],
      ['read access to the whole Account', await approved('Harbor', harbor, 'read'), 'Harbor'],
      ['change access to the whole Account', await approved('Harbor', harbor, 'read-write'), 'Harbor'],
      ['no approval', h.operator('Juniper', { approved: false }).access.id, 'Juniper'],
      ['change access to the whole Account', await approved('Juniper', ['Juniper'], 'read-write'), 'Juniper'],
    ];
    const before = reached.length;
    const seen: Record<string, Record<string, string>> = {};
    const want: Record<string, Record<string, string>> = {};
    for (const [approval, id, account] of callers) {
      const sub = account === 'Harbor' ? 'Acme' : 'Juniper';
      seen[`${account}, ${approval}, at Account scope`] = await each(operatorIn(id, account, null));
      want[`${account}, ${approval}, at Account scope`] = all(ELSEWHERE);
      seen[`${account}, ${approval}, in ${sub}`] = await each(operatorIn(id, account, sub), [ANYWHERE]);
      want[`${account}, ${approval}, in ${sub}`] = all(ELSEWHERE, [ANYWHERE]);
    }
    const widest = callers[4]?.[1] ?? '';
    seen['guard: Harbor, change access to the whole Account, a list of its Users'] = { 'users.list': said(await operatorIn(widest, 'Harbor', null)('users.list', {})).slice(0, 2) };
    want['guard: Harbor, change access to the whole Account, a list of its Users'] = { 'users.list': 'ok' };
    expect(seen).toEqual(want);
    expect(reached.slice(before), 'calls that reached a handler').toEqual([]);
  }, 5 * MINUTE);

  it("an Operator in the install's own Account takes each with no approval, and each handler runs once, there", async () => {
    const id = `staff-${newId()}`;
    const before = reached.length;
    expect(await each(staff(id))).toEqual(all('ok, and its handler ran'));
    expect(reached.slice(before)).toEqual(FLAGGED.map((tool) => ({ tool, accountId: install().accountId, subAccountId: null, principal: `operator:${id}` })));
  }, 5 * MINUTE);

  it("called inside another tool, a flagged write whose handler holds no Operator refuses an Operator in a customer's Account through tools.call and through an Operator's own tool, with every approval and none, and is theirs in the install's own Account", async () => {
    const changeAll = await approved('Harbor', ['Acme', 'Birch', 'Cedar'], 'read-write');
    const none = h.operator('Juniper', { approved: false }).access.id;
    const INNER = ['relay-connection.switch', 'relay-connection.disconnect'] as const;
    const inputs: Record<string, unknown> = { 'relay-connection.switch': { provider: 'email', through: 'own' }, 'relay-connection.disconnect': {} };
    const inside =
      (outer: string) =>
      (tool: string): [string, unknown] => [outer, { name: tool, input: inputs[tool] }];
    const seen = {
      "guard: Harbor, an Operator's own tool reaching a read the approval covers": said(await operatorIn(changeAll, 'Harbor', null)(OWN_WORK_CALL, { name: 'users.list', input: {} })).slice(0, 2),
      'Harbor, change access to the whole Account, through tools.call': await each(operatorIn(changeAll, 'Harbor', null), INNER, inside('tools.call')),
      "Harbor, change access to the whole Account, through an Operator's own tool": await each(operatorIn(changeAll, 'Harbor', null), INNER, inside(OWN_WORK_CALL)),
      "Juniper, no approval, through an Operator's own tool": await each(operatorIn(none, 'Juniper', null), INNER, inside(OWN_WORK_CALL)),
      "the install's own Account, through an Operator's own tool": Object.fromEntries(Object.entries(await each(staff(), INNER, inside(OWN_WORK_CALL))).map(([tool, answer]) => [tool, answer.startsWith('forbidden') ? answer : 'not refused'])),
    };
    expect(seen).toEqual({
      "guard: Harbor, an Operator's own tool reaching a read the approval covers": 'ok',
      'Harbor, change access to the whole Account, through tools.call': all(ELSEWHERE, INNER),
      "Harbor, change access to the whole Account, through an Operator's own tool": all(ELSEWHERE, INNER),
      "Juniper, no approval, through an Operator's own tool": all(ELSEWHERE, INNER),
      "the install's own Account, through an Operator's own tool": all('not refused', INNER),
    });
  }, 5 * MINUTE);

});
