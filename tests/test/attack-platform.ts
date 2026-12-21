// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes } from 'node:crypto';
import { SubAccountMoveError, addPublicToken, moveSubAccount, offerSubAccountMove, removePublicToken, withdrawSubAccountMove } from '@mados/db';
import { fixturePermissionCheck } from '../src/rust-permissions.ts';
import { type AppInstall, type PermissionCheckOptions, type WorkflowIdentity } from '@mados/roles';
import { newId, type TenantContext } from '@mados/shared';
import {
  ToolError,
  defineTool,
  uuidv7,
  type AnyTool,
  type CallResult,
  type PermissionCheck,
  type PrincipalKind,
  type ToolContext,
} from '@mados/tools';
import * as z from 'zod';
import { defaultTools, type BootOptions, type Harness, type Outcome } from '../src/index.ts';
import { bootWithBay, type AccessHarness } from './access/support.ts';

export const OWNER = 'Owner of Harbor';
export const ADMIN = 'Admin of Harbor';
export const PAGE = 'fxp.page';

const STAFF: readonly PrincipalKind[] = ['user', 'connected-assistant', 'in-app-assistant', 'routine', 'workflow', 'app'];

export interface PlatformHooks {
  app: AppInstall | null;
  workflow: WorkflowIdentity | null;
}

export function newPlatformHooks(): PlatformHooks {
  return { app: null, workflow: null };
}

const Result = z.object({ ok: z.boolean(), code: z.string().nullable(), data: z.unknown() });
export type NestedResult = z.infer<typeof Result>;

function asResult(result: CallResult): NestedResult {
  return result.ok ? { ok: true, code: null, data: result.data } : { ok: false, code: result.error.code, data: result.error.message };
}

const Call = z.object({ tool: z.string(), input: z.record(z.string(), z.unknown()), subAccountId: z.string().optional(), key: z.string().optional() });
type CallSpec = z.infer<typeof Call>;

async function runCalls(calls: readonly CallSpec[], context: ToolContext): Promise<NestedResult[]> {
  const out: NestedResult[] = [];
  for (const c of calls) {
    const options = { ...(c.subAccountId === undefined ? {} : { subAccountId: c.subAccountId }), ...(c.key === undefined ? {} : { key: c.key }) };
    out.push(asResult(await context.tools.call(c.tool, c.input, options)));
  }
  return out;
}

const COPY = { snapshots: 'not-applicable', sharedItems: 'not-applicable' } as const;

const pageToken = (input: { token: string }) => ({ kind: PAGE, value: input.token });

function pageTools(): AnyTool[] {
  const view = defineTool({
    name: 'fxp.page.view',
    title: 'View a fixture page',
    description: 'Fixture: what a hosted page shows its visitor, and the scope the call runs in.',
    input: z.object({ token: z.string() }),
    output: z.object({ subAccountId: z.string().nullable(), principal: z.string() }),
    scope: 'sub-account',
    tables: [],
    actionClass: 'read',
    undo: { none: 'A read.' },
    caps: {},
    spends: false,
    permission: { module: 'payments', action: 'view' },
    principals: ['visitor', 'user'],
    sensitive: false,
    consent: false,
    exposure: 'all',
    copy: COPY,
    examples: [{ token: 'x'.repeat(32) }],
    visitor: { token: pageToken },
    handler: (_input, context) => Promise.resolve({ subAccountId: context.tenant.subAccountId, principal: context.tenant.principal.id }),
  });
  const pay = defineTool({
    name: 'fxp.page.pay',
    title: 'Pay on a fixture page',
    description: 'Fixture: a visitor pays on a hosted page. Irreversible; runs the nested calls its input lists.',
    input: z.object({ token: z.string(), amount: z.number().int().positive(), calls: z.array(Call).max(5).default([]) }),
    output: z.object({ payment: z.string(), subAccountId: z.string().nullable(), principal: z.string(), results: z.array(Result) }),
    scope: 'sub-account',
    tables: ['fixture'],
    actionClass: 'irreversible',
    undo: { none: 'A payment.' },
    caps: {},
    spends: false,
    permission: { module: 'payments', action: 'create' },
    principals: ['visitor', 'user'],
    sensitive: false,
    consent: false,
    exposure: 'all',
    copy: COPY,
    examples: [{ token: 'x'.repeat(32), amount: 1 }],
    visitor: { token: pageToken, mayCall: ['fxp.page.mark'] },
    handler: async (input, context) => {
      const results = await runCalls(input.calls, context);
      const payment = newId();
      context.activity.event({ type: 'fxp.page.paid', schemaVersion: 1, data: { payment, token: input.token, amount: input.amount } });
      return { payment, subAccountId: context.tenant.subAccountId, principal: context.tenant.principal.id, results };
    },
  });
  const edit = (name: string, refusesDirect: boolean) =>
    defineTool({
      name,
      title: name,
      description: `Fixture: an edit a hosted page may make for its visitor (${name}).`,
      input: z.object({ token: z.string() }),
      output: z.object({ marked: z.string(), via: z.array(z.string()) }),
      scope: 'sub-account',
      tables: ['fixture'],
      actionClass: 'irreversible',
      undo: { none: 'A fixture.' },
      caps: {},
      spends: false,
      permission: { module: 'payments', action: 'edit' },
      principals: ['visitor', 'user'],
      sensitive: false,
      consent: false,
      exposure: 'all',
      copy: COPY,
      examples: [{ token: 'x'.repeat(32) }],
      visitor: { token: pageToken },
      handler: (input, context) => {
        const via = [...(context.via ?? [])];
        if (refusesDirect && context.tenant.principal.kind === 'visitor' && via.length === 0) {
          throw new ToolError({ code: 'forbidden', message: `${name} is reached only through its page.` });
        }
        context.activity.event({ type: `${name}.ran`, schemaVersion: 1, data: { token: input.token } });
        return Promise.resolve({ marked: input.token, via });
      },
    });
  return [view, pay, edit('fxp.page.mark', true), edit('fxp.page.other', false)];
}

function issueTool(): AnyTool {
  return defineTool({
    name: 'fxp.issue',
    title: 'Give out a fixture page token',
    description: "Fixture: gives out (or takes back) a hosted page's public token in the call's Sub-account.",
    input: z.object({ value: z.string(), kind: z.string().default(PAGE), remove: z.boolean().default(false) }),
    output: z.object({ found: z.boolean() }),
    scope: 'either',
    tables: ['fixture'],
    actionClass: 'irreversible',
    undo: { none: 'A fixture.' },
    caps: {},
    spends: false,
    permission: { module: 'payments', action: 'create' },
    principals: STAFF,
    sensitive: false,
    consent: false,
    exposure: 'all',
    copy: COPY,
    examples: [{ value: 'x'.repeat(32) }],
    handler: async (input, context) => {
      const db = context.db;
      if (!db) throw new Error('fxp.issue needs the database');
      let found = true;
      await db.query('SAVEPOINT fxp_issue');
      try {
        if (input.remove) found = await removePublicToken(db, { kind: input.kind, value: input.value });
        else await addPublicToken(db, { kind: input.kind, value: input.value });
        await db.query('RELEASE SAVEPOINT fxp_issue');
      } catch (err) {
        await db.query('ROLLBACK TO SAVEPOINT fxp_issue');
        throw new ToolError({ code: 'invalid_input', message: `The token was refused: ${err instanceof Error ? err.message : String(err)}` });
      }
      context.activity.event({ type: 'fxp.issued', schemaVersion: 1, data: { remove: input.remove } });
      return { found };
    },
  });
}

function reachTool(): AnyTool {
  return defineTool({
    name: 'fxp.reach',
    title: 'Reach into Sub-accounts',
    description: 'Fixture: runs the nested calls its input lists, each in the Sub-account it names.',
    input: z.object({ calls: z.array(Call).max(10).default([]) }),
    output: z.object({ results: z.array(Result) }),
    scope: 'either',
    tables: ['fixture'],
    actionClass: 'reversible',
    undo: { tool: 'activity-log.undo' },
    caps: {},
    spends: false,
    permission: { module: 'contacts', action: 'edit' },
    principals: STAFF,
    sensitive: false,
    consent: false,
    exposure: 'all',
    copy: COPY,
    examples: [{}],
    mcp: { core: true },
    handler: async (input, context) => {
      const results = await runCalls(input.calls, context);
      context.activity.event({ type: 'fxp.reach.ran', schemaVersion: 1, data: { calls: results.length } });
      return { results };
    },
  });
}

const ScopeOutput = z.object({
  tenantSubAccountId: z.string().nullable(),
  enteredSubAccountId: z.string().nullable(),
  enteredSubAccountIds: z.array(z.string()),
  contactSubAccountIds: z.array(z.string()),
});
export type ScopeReport = z.infer<typeof ScopeOutput>;

function scopeTool(): AnyTool {
  return defineTool({
    name: 'fxp.scope',
    title: 'Report the scope',
    description: "Fixture: the scope this call runs in, as given and as its transaction entered it, and whose Contacts it sees.",
    input: z.object({}),
    output: ScopeOutput,
    scope: 'either',
    tables: [],
    actionClass: 'read',
    undo: { none: 'A read.' },
    caps: {},
    spends: false,
    permission: { module: 'contacts', action: 'view' },
    principals: STAFF,
    sensitive: false,
    consent: false,
    exposure: 'all',
    copy: COPY,
    examples: [{}],
    mcp: { core: true },
    handler: async (_input, context) => {
      const db = context.db;
      if (!db) throw new Error('fxp.scope needs the database');
      const entered = await db.query<{ sub: string | null; subs: string[] }>('SELECT tenancy.sub_account_id()::text AS sub, tenancy.sub_account_ids()::text[] AS subs');
      const contacts = await db.query<{ sub_account_id: string }>('SELECT DISTINCT sub_account_id::text FROM contacts ORDER BY 1');
      return {
        tenantSubAccountId: context.tenant.subAccountId,
        enteredSubAccountId: entered.rows[0]?.sub ?? null,
        enteredSubAccountIds: entered.rows[0]?.subs ?? [],
        contactSubAccountIds: contacts.rows.map((r) => r.sub_account_id),
      };
    },
  });
}

function moveTool(): AnyTool {
  return defineTool({
    name: 'fxp.move',
    title: 'Move a Sub-account',
    description: 'Fixture: offers a Sub-account to another Account, withdraws the offer, or accepts one, with @mados/db.',
    input: z.object({ action: z.enum(['offer', 'withdraw', 'accept']), subAccountId: z.string(), toAccountId: z.string().optional(), brandId: z.string().optional() }),
    output: z.object({ done: z.boolean(), fromAccountId: z.string().nullable() }),
    scope: 'either',
    tables: ['fixture'],
    actionClass: 'irreversible',
    undo: { none: 'A handover.' },
    caps: {},
    spends: false,
    permission: { module: 'users', action: 'manage-settings' },
    principals: ['user'],
    sensitive: false,
    consent: false,
    exposure: 'all',
    copy: COPY,
    examples: [{ action: 'withdraw', subAccountId: '00000000-0000-7000-8000-000000000000' }],
    handler: async (input, context) => {
      const db = context.db;
      if (!db) throw new Error('fxp.move needs the database');
      let done = true;
      let fromAccountId: string | null = null;
      await db.query('SAVEPOINT fxp_move');
      try {
        if (input.action === 'offer') await offerSubAccountMove(db, { subAccountId: input.subAccountId, toAccountId: input.toAccountId ?? '' });
        else if (input.action === 'withdraw') done = await withdrawSubAccountMove(db, { subAccountId: input.subAccountId });
        else {
          const moved = await moveSubAccount(db, {
            subAccountId: input.subAccountId,
            ...(input.brandId === undefined ? {} : { brandId: input.brandId }),
            action: 'fxp.move',
            entryId: uuidv7(),
          });
          fromAccountId = moved.fromAccountId;
        }
        await db.query('RELEASE SAVEPOINT fxp_move');
      } catch (err) {
        await db.query('ROLLBACK TO SAVEPOINT fxp_move');
        if (err instanceof SubAccountMoveError) throw new ToolError({ code: 'invalid_input', message: err.message });
        throw err;
      }
      context.activity.event({ type: 'fxp.moved', schemaVersion: 1, data: { action: input.action, subAccountId: input.subAccountId } });
      return { done, fromAccountId };
    },
  });
}

export function platformTools(): AnyTool[] {
  return [...pageTools(), issueTool(), reachTool(), scopeTool(), moveTool()];
}

export function withAppsAndWorkflows(hooks: PlatformHooks, h: () => Harness | null): (inner: PermissionCheck) => PermissionCheck {
  let made: PermissionCheck | null = null;
  return (inner) => ({
    async check(request) {
      const kind = request.tenant.principal.kind;
      if (kind !== 'app' && kind !== 'workflow') return inner.check(request);
      const harness = h();
      if (!harness) throw new Error('the harness is not booted');
      const sources: PermissionCheckOptions['sources'] = {
        apps: { find: () => Promise.resolve(hooks.app) },
        workflows: { find: () => Promise.resolve(hooks.workflow) },
      };
      made ??= fixturePermissionCheck({ db: harness.db, sources });
      return made.check(request);
    },
  });
}

export async function bootPlatform(hooks: PlatformHooks, options: Omit<BootOptions, 'database' | 'tools'> = {}): Promise<AccessHarness> {
  let h: AccessHarness | null = null;
  const own = withAppsAndWorkflows(hooks, () => h);
  const outer = options.permissions;
  h = await bootWithBay({
    ...options,
    tools: (deps) => [...defaultTools(deps), ...platformTools()],
    permissions: (check) => {
      const mine = own(check);
      return outer ? outer(mine) : mine;
    },
  });
  return h;
}

export function ok<T = Record<string, unknown>>(outcome: Outcome | CallResult, what: string): T {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  return outcome.data as T;
}

export function code(outcome: Outcome | CallResult): string {
  return outcome.ok ? 'ok' : outcome.error.code;
}

export const said = (outcome: Outcome | CallResult): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data)}` : JSON.stringify(outcome.error));

export function must(condition: boolean, message: string): void {
  if (!condition) throw new Error(message);
}

export function rest(h: Harness, who: string = OWNER, subAccount: string | null = 'Acme', brand?: string) {
  return h.as(who, { subAccount, ...(brand === undefined ? {} : { brand }) }).driver('rest');
}

export function nested(tool: string, input: Record<string, unknown>, subAccountId?: string, key?: string): CallSpec {
  return { tool, input, ...(subAccountId === undefined ? {} : { subAccountId }), ...(key === undefined ? {} : { key }) };
}

export function results(outcome: Outcome | CallResult, what: string): NestedResult[] {
  return ok<{ results: NestedResult[] }>(outcome, what).results;
}

export const freshToken = (): string => `pg_${randomBytes(24).toString('hex')}`;

export function issue(h: Harness, subAccount: string, value: string, who = OWNER): Promise<Outcome> {
  return rest(h, who, subAccount).call('fxp.issue', { value });
}

export async function pageIn(h: Harness, subAccount = 'Acme'): Promise<string> {
  const value = freshToken();
  ok(await issue(h, subAccount, value), `giving out a page token in ${subAccount}`);
  return value;
}

export interface Visit {
  status: number;
  body: string;
  json: { ok?: boolean; data?: Record<string, unknown>; error?: { code: string; message: string } };
}

export async function visit(h: Harness, host: string, tool: string, input: Record<string, unknown>, headers: Record<string, string> = {}): Promise<Visit> {
  const path = `/${tool.split('.').join('/')}`;
  const read = h.registry.get(tool)?.actionClass === 'read';
  const query = new URLSearchParams(Object.entries(input).map(([k, v]): [string, string] => [k, String(v)])).toString();
  const response = await h.fetch(
    read ? `https://${host}${path}?${query}` : `https://${host}${path}`,
    read ? { method: 'GET', headers } : { method: 'POST', headers: { 'content-type': 'application/json', ...headers }, body: JSON.stringify(input) },
  );
  const body = await response.text();
  let json: Visit['json'];
  try {
    json = JSON.parse(body) as Visit['json'];
  } catch {
    json = {};
  }
  return { status: response.status, body, json };
}

export const hostOf = (h: Harness, brand: string): string => h.world.brand(brand).host;

export async function eventsWith(h: Harness, type: string, key: string, value: string): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: string }>(
    "SELECT count(*) AS n FROM outbox_events WHERE kind = 'business' AND event_type = $1 AND data ->> $2 = $3",
    [type, key, value],
  );
  return Number(rows[0]?.n ?? 0);
}

export async function contact(h: Harness, subAccount: string, city: string, who = OWNER): Promise<string> {
  return ok<{ id: string }>(
    await rest(h, who, subAccount).call('contacts.create', { firstName: 'Platform', email: `p-${newId()}@example.com`, city }),
    `adding a Contact in ${subAccount}`,
  ).id;
}

export async function cityOf(h: Harness, id: string): Promise<string | null> {
  const { rows } = await h.pools.admin.query<{ city: string | null }>('SELECT city FROM contacts WHERE id = $1', [id]);
  return rows[0]?.city ?? null;
}

export async function lastEntry(h: Harness, action: string, account = 'Harbor'): Promise<{ id: string; sub_account_id: string | null }> {
  const { rows } = await h.pools.admin.query<{ id: string; sub_account_id: string | null }>(
    'SELECT id::text, sub_account_id::text FROM activity_log WHERE account_id = $1 AND action = $2 ORDER BY at DESC, id DESC LIMIT 1',
    [h.world.account(account).id, action],
  );
  const row = rows[0];
  if (!row) throw new Error(`no ${action} entry in ${account}`);
  return row;
}

export async function accountLevelEdit(h: Harness, edits: readonly { id: string; subAccount: string; city: string }[]): Promise<string> {
  const outcome = await rest(h, OWNER, null).call('fxp.reach', {
    calls: edits.map((e, i) => nested('contacts.update', { id: e.id, city: e.city }, h.world.subAccount(e.subAccount).id, `edit-${i}`)),
  });
  const done = results(outcome, 'the Account-level edit');
  must(done.every((r) => r.ok), `a nested edit failed: ${said(outcome)}`);
  return (await lastEntry(h, 'fxp.reach')).id;
}

export async function setStanding(h: Harness, what: 'paused' | 'deleted' | 'closed', name: string, on: boolean): Promise<void> {
  const at = on ? 'now()' : 'NULL';
  if (what === 'closed') await h.pools.admin.query(`UPDATE accounts SET closed_at = ${at} WHERE id = $1`, [h.world.account(name).id]);
  else await h.pools.admin.query(`UPDATE sub_accounts SET ${what}_at = ${at} WHERE id = $1`, [h.world.subAccount(name).id]);
}

export async function whileStanding<T>(h: Harness, what: 'paused' | 'deleted' | 'closed', name: string, fn: () => Promise<T>): Promise<T> {
  await setStanding(h, what, name, true);
  try {
    return await fn();
  } finally {
    await setStanding(h, what, name, false);
  }
}

export function machineTenant(h: Harness, kind: 'app' | 'workflow', subAccount: string, id = `${kind}-${newId()}`): TenantContext {
  return { accountId: h.world.account('Harbor').id, subAccountId: h.world.subAccount(subAccount).id, principal: { kind, id }, permissionVersion: 1 };
}

export async function harborKey(h: Harness): Promise<string> {
  const made = await h.as('Owner of Harbor', { subAccount: null }).driver('rest').call('keys.create', { name: `machine ${newId().slice(-6)}`, kind: 'master' });
  if (!made.ok) throw new Error(`making a key: ${JSON.stringify(made.error)}`);
  return (made.data as { id: string }).id;
}

export const anApp = (subAccounts: AppInstall['subAccounts'] = 'all'): AppInstall => ({
  id: newId(),
  installerRole: { builtIn: 'admin' },
  scopes: { contacts: ['view', 'edit'] },
  sensitiveTools: [],
  subAccounts,
  expiresAt: null,
  revoked: false,
});

export async function pageTokensStayOnTheirBrand(h: Harness): Promise<void> {
  const acme = await pageIn(h, 'Acme');
  const birch = await pageIn(h, 'Birch');
  const home = await visit(h, hostOf(h, 'Harbor Digital'), 'fxp.page.pay', { token: acme, amount: 1 });
  must(home.status === 200 && home.json.data?.['subAccountId'] === h.world.subAccount('Acme').id, `Acme's token at home: ${home.status} ${home.body}`);
  for (const [what, host, token] of [
    ["Acme's token on Bay", hostOf(h, 'Bay'), acme],
    ["Acme's token on Juniper", hostOf(h, 'Juniper'), acme],
    ["Birch's token on Harbor Digital", hostOf(h, 'Harbor Digital'), birch],
  ] as const) {
    const away = await visit(h, host, 'fxp.page.pay', { token, amount: 1 });
    must(away.status === 401 && away.json.error?.code === 'unauthenticated', `${what}: ${away.status} ${away.body}`);
  }
  must((await eventsWith(h, 'fxp.page.paid', 'token', birch)) === 0, "Birch's page was paid away from its Brand");
}

export async function visitorsReachOnlyMayCall(h: Harness): Promise<void> {
  const token = await pageIn(h);
  const other = freshToken();
  const paid = await visit(h, hostOf(h, 'Harbor Digital'), 'fxp.page.pay', {
    token,
    amount: 5,
    calls: [nested('fxp.page.mark', { token }), nested('fxp.page.other', { token: other })],
  });
  must(paid.status === 200, `the visitor's payment: ${paid.status} ${paid.body}`);
  const [mark, beyond] = (paid.json.data?.['results'] ?? []) as NestedResult[];
  must(mark?.ok === true, `the listed nested call: ${JSON.stringify(mark)}`);
  must(beyond?.ok === false && beyond.code === 'forbidden', `the unlisted nested call: ${JSON.stringify(beyond)}`);
  must((await eventsWith(h, 'fxp.page.other.ran', 'token', other)) === 0, 'the unlisted nested call ran');
}

export async function nestedCallsStayInReach(h: Harness): Promise<void> {
  const outcome = await rest(h, 'Kim', null).call('fxp.reach', { calls: [nested('fxp.scope', {}, h.world.subAccount('Birch').id)] });
  const [inBirch] = results(outcome, "Kim's Account-scope call naming Birch");
  must(inBirch?.ok === false && inBirch.code === 'not_found', `Kim's nested call in Birch: ${JSON.stringify(inBirch)}`);
}

export async function agentsAskBeforeAccountUndo(h: Harness): Promise<void> {
  const x = await contact(h, 'Acme', 'Before agent undo');
  const entryId = await accountLevelEdit(h, [{ id: x, subAccount: 'Acme', city: 'After agent edit' }]);
  const outcome = await h.assistant(OWNER).driver('mcp').call('activity-log.undo', { entryId });
  must(code(outcome) === 'approval_required', `the assistant's Account-scope undo: ${said(outcome)}`);
  must((await cityOf(h, x)) === 'After agent edit', 'the assistant undid an Account-level change without a person');
}
