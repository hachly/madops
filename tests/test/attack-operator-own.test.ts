// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash, randomBytes, randomUUID } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { newId, type TenantContext } from '@mados/shared';
import { indexTools, type AnyTool, type Registry, type Surface } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { restDriver } from '../src/drivers.ts';
import { boot, type Driver, type Harness, type Outcome } from '../src/index.ts';
import { subject } from '../src/seed.ts';

const MINUTE = 60_000;
const OWNER = 'Owner of Harbor';
const HARBOR_ADMIN = 'Admin of Harbor';
const JUNIPER_OWNER = 'Owner of Juniper';
const RETURN = 'https://app.harbor-digital.example/agency/settings/relay';
const INSTALL_RETURN = 'https://app.madops.example/agency/settings/relay';

const EIGHT = [
  'relay-connection.start',
  'relay-connection.finish',
  'relay-connection.switch',
  'relay-backups.start',
  'relay-backups.list',
  'relay-backups.fetch',
  'relay-backups.delete',
  'relay-connection.disconnect',
] as const;
type Flagged = (typeof EIGHT)[number];
type Inputs = Record<Flagged, Record<string, unknown>>;
const THROUGH: readonly string[] = ['relay-connection.start', 'relay-connection.finish', 'relay-connection.switch', 'relay-backups.start', 'relay-backups.delete', 'relay-connection.disconnect'];

const ELSEWHERE = "forbidden: An Operator takes this only in the install's own Account.";
const HELD =
  "forbidden: Only whoever may change provider settings in the Account this install's setup made, or an Operator of this install, connects it to a relay, switches a provider or disconnects it.";
const accountLevel = (tool: string): string => `forbidden: ${tool} is an Account-level action; a Sub-account session cannot take it.`;
const NO_APPROVAL = "forbidden: An Operator reaches a customer's data only with that customer's approval.";
const SENSITIVE = 'forbidden: Operators do not take sensitive actions in customer data.';
const AGENT_NO_RIGHT = 'forbidden: The User this agent acts for may not change Settings.';
const NOTHING = { available: false, connected: false, source: null, relay: null, account: null, installId: null, level: null, connectedAt: null, balance: null, suspended: null, problem: null, defaultRelay: null, providers: [] };

const OWN_WORK_CALL = 'fixture.own-work.call';
const FLAGGED_CALL = 'fixture.flagged.call';
function callers(registry: Registry): Registry {
  const byName = registry.get('tools.call');
  if (!byName) throw new Error('tools.call is not registered');
  const ownWork: AnyTool = { ...byName, name: OWN_WORK_CALL, permission: { module: 'operations', action: 'view' } };
  const flagged: AnyTool = { ...byName, name: FLAGGED_CALL, permission: { module: 'settings', action: 'manage-settings' }, principals: ['operator', 'user'], operatorOwn: true };
  return indexTools([...registry.tools, ownWork, flagged]);
}

const code = (o: Outcome): string => (o.ok ? 'ok' : o.error.code);
const said = (o: Outcome): string => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message}`);
function ok<T = Record<string, unknown>>(o: Outcome, what: string): T {
  if (!o.ok) throw new Error(`${what}: ${JSON.stringify(o.error)}`);
  return o.data as T;
}
const tag = (): string => randomUUID().slice(0, 8);
const each = (answer: string | ((tool: Flagged) => string)): Record<string, string> => Object.fromEntries(EIGHT.map((tool) => [tool, typeof answer === 'string' ? answer : answer(tool)]));

type Call = (tool: string, input: unknown) => Promise<Outcome>;
const by = (driver: Driver): Call => (tool, input) => driver.call(tool, input);

function backup(): { content: Uint8Array; declared: Record<string, unknown> } {
  const content = new Uint8Array(Buffer.concat([Buffer.from('age-encryption.org/v1\n'), randomBytes(64)]));
  return { content, declared: { name: `mados-${tag()}.sql.age`, bytes: content.byteLength, sha256: createHash('sha256').update(content).digest('hex'), scheme: 'age-v1', keyHint: 'owner-2026' } };
}

describe("an install whose first-run Account is Harbor, with Juniper a customer's Account", () => {
  let h: Harness;
  beforeAll(async () => {
    h = await boot({ runtimeRegistry: callers });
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
  const operatorIn = (id: string, account: string, subAccount: string | null): Call =>
    as({ accountId: h.world.account(account).id, subAccountId: subAccount === null ? null : h.world.subAccount(subAccount).id, principal: { kind: 'operator', id }, permissionVersion: 1 });
  const staff = (id = `staff-${newId()}`): Call => as({ accountId: install().accountId, subAccountId: null, principal: { kind: 'operator', id }, permissionVersion: 1 });

  const owner = (): Driver => h.as(OWNER).driver('rest');
  const connected = async (): Promise<boolean> => ok<{ connected: boolean }>(await owner().call('relay-connection.get', {}), 'reading the connection').connected;
  async function agreed(call: Call, returnsTo: string): Promise<{ code: string; state: string }> {
    const started = ok<{ address: string }>(await call('relay-connection.start', { returnsTo }), 'starting a connect');
    const back = await h.fakes.relay.fetch(new Request(started.address));
    const returned = new URL(back.headers.get('location') ?? 'https://none.invalid/');
    return { code: returned.searchParams.get('code') ?? '', state: returned.searchParams.get('state') ?? '' };
  }
  async function upload(address: string, content: Uint8Array): Promise<void> {
    const put = await h.fakes.relay.fetch(new Request(address, { method: 'PUT', headers: { 'content-type': 'application/octet-stream' }, body: content }));
    if (put.status !== 200) throw new Error(`the relay did not keep the backup: ${put.status} ${await put.text()}`);
  }
  async function ready(): Promise<Inputs> {
    if (!(await connected())) ok(await owner().call('relay-connection.finish', await agreed(by(owner()), RETURN)), 'connecting the install');
    ok(await owner().call('relay-connection.switch', { provider: 'email', through: 'relay' }), 'email through the relay to begin with');
    let kept = [...h.fakes.relay.files.kept.keys()][0];
    if (kept === undefined) {
      const one = backup();
      const started = ok<{ id: string; uploadUrl: string }>(await owner().call('relay-backups.start', one.declared), 'declaring a backup');
      await upload(started.uploadUrl, one.content);
      kept = started.id;
    }
    return {
      'relay-connection.start': { returnsTo: RETURN },
      'relay-connection.finish': await agreed(by(owner()), RETURN),
      'relay-connection.switch': { provider: 'email', through: 'own' },
      'relay-backups.start': backup().declared,
      'relay-backups.list': {},
      'relay-backups.fetch': { id: kept },
      'relay-backups.delete': { id: kept },
      'relay-connection.disconnect': {},
    };
  }
  async function snapshot(): Promise<string> {
    const objects = await h.pools.admin.query("SELECT account_id::text, kind, version::text, (deleted_at IS NOT NULL) AS deleted, data FROM platform_objects WHERE kind IN ('relay-connection', 'relay-backup') ORDER BY account_id, kind, id");
    const sealed = await h.pools.admin.query("SELECT id::text, account_id::text FROM secrets.secrets WHERE purpose = 'platform.relay-key' ORDER BY account_id, id");
    const logged = await h.pools.admin.query('SELECT account_id::text, action, count(*)::int AS n FROM activity_log WHERE action = ANY($1::text[]) GROUP BY 1, 2 ORDER BY 1, 2', [[...EIGHT]]);
    return JSON.stringify({
      objects: objects.rows,
      sealed: sealed.rows,
      logged: logged.rows,
      kept: [...h.fakes.relay.files.kept.keys()].sort(),
      asked: h.fakes.relay.calls.filter((c) => c.seam === 'relay.files').length,
      keys: h.fakes.relay.issued.length,
    });
  }
  async function takes(call: Call, inputs: Inputs, answer: (o: Outcome) => string = said): Promise<Record<string, string>> {
    const out: Record<string, string> = {};
    for (const tool of EIGHT) out[tool] = answer(await call(tool, inputs[tool]));
    return out;
  }
  async function told(call: Call): Promise<string> {
    const got = await call('relay-connection.get', {});
    if (!got.ok) return said(got);
    return isDeepStrictEqual(got.data, NOTHING) ? 'nothing' : JSON.stringify(got.data);
  }
  async function cycle(call: Call, returnsTo: string): Promise<Record<string, string>> {
    const out: Record<string, string> = {};
    const started = await call('relay-connection.start', { returnsTo });
    out['relay-connection.start'] = said(started);
    let good = { code: 'no-code-was-given', state: 'no-state-was-given' };
    if (started.ok) {
      const back = await h.fakes.relay.fetch(new Request((started.data as { address: string }).address));
      const returned = new URL(back.headers.get('location') ?? 'https://none.invalid/');
      good = { code: returned.searchParams.get('code') ?? '', state: returned.searchParams.get('state') ?? '' };
    }
    const finished = await call('relay-connection.finish', good);
    out['relay-connection.finish'] = finished.ok && (finished.data as { connected?: boolean }).connected !== true ? 'ok, and not connected' : said(finished);
    const email = finished.ok ? (finished.data as { providers?: { provider: string; through: string }[] }).providers?.find((p) => p.provider === 'email')?.through : undefined;
    out['relay-connection.switch'] = said(await call('relay-connection.switch', { provider: 'email', through: email === 'relay' ? 'own' : 'relay' }));
    const one = backup();
    const declared = await call('relay-backups.start', one.declared);
    out['relay-backups.start'] = said(declared);
    let id = 'b_none';
    if (declared.ok) {
      const made = declared.data as { id: string; uploadUrl: string };
      await upload(made.uploadUrl, one.content);
      id = made.id;
    }
    const listed = await call('relay-backups.list', {});
    out['relay-backups.list'] = listed.ok && !(listed.data as { backups: { id: string }[] }).backups.some((b) => b.id === id) ? 'ok, without the backup' : said(listed);
    out['relay-backups.fetch'] = said(await call('relay-backups.fetch', { id }));
    out['relay-backups.delete'] = said(await call('relay-backups.delete', { id }));
    const ended = await call('relay-connection.disconnect', {});
    out['relay-connection.disconnect'] = ended.ok && (ended.data as { connected?: boolean }).connected !== false ? 'ok, and still connected' : said(ended);
    return out;
  }

  async function approved(account: 'Harbor' | 'Juniper', subAccounts: readonly string[], scope: 'read' | 'read-write'): Promise<string> {
    const operator = h.operator(account, { approved: false });
    const request = ok<{ id: string }>(
      await operator.driver('internal').call('operator-access.request', { subAccountIds: subAccounts.map((name) => h.world.subAccount(name).id), scope, hours: 4, reason: 'Looking into a support request.' }),
      'an Operator asking for access',
    );
    ok(await h.as(account === 'Harbor' ? OWNER : JUNIPER_OWNER).driver('rest').call('operator-access.decide', { id: request.id, decision: 'approve' }), "the customer's Owner approving it");
    return operator.access.id;
  }
  const ALL_OF_HARBOR = ['Acme', 'Birch', 'Cedar'] as const;

  async function staffUser(): Promise<{ id: string; rest: Driver; version: number }> {
    const at = install();
    const id = newId();
    const sub = subject();
    await h.pools.migrator.query('INSERT INTO users (account_id, id, email, name, reach) VALUES ($1, $2, $3, $4, $5)', [at.accountId, id, `operator-${tag()}@mados.example`, 'A staff Operator', 'all']);
    await h.pools.migrator.query('INSERT INTO identity.subjects (account_id, subject, user_id) VALUES ($1, $2, $3)', [at.accountId, sub, id]);
    await h.pools.migrator.query('INSERT INTO account_user_roles (account_id, user_id, built_in) VALUES ($1, $2, $3)', [at.accountId, id, 'owner']);
    const { rows } = await h.pools.migrator.query<{ v: string }>('SELECT permission_version AS v FROM users WHERE account_id = $1 AND id = $2', [at.accountId, id]);
    const token = async () => (await h.provider.issue({ host: at.host, clientId: at.clients.web, subject: sub, audience: [at.clients.web, at.audience] })).accessToken;
    return { id, rest: restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: at.host, subAccountId: null, token }), version: Number(rows[0]?.v ?? 1) };
  }
  async function settingsOnly(ownerName: string, userName: string): Promise<void> {
    const actor = await h.tenant(ownerName, null);
    const role = await h.roles.create(actor, { name: `Provider settings only ${tag()}`, rights: { settings: ['view', 'manage-settings'] } });
    if (!role.id) throw new Error('the Role has no id');
    await h.roles.assign(actor, h.world.user(userName).id, { roleId: role.id });
  }
  async function entries(accountId: string, principalId: string): Promise<{ action: string; by: string; onBehalfOf: string | null; names: string[] }[]> {
    const { rows } = await h.pools.admin.query<{ action: string; by: string; on_behalf_of: string | null; names: string[] }>(
      `SELECT e.action, e.principal_kind AS by, e.on_behalf_of, array_remove(array_agg(DISTINCT l.record_kind), NULL) AS names
         FROM activity_log e LEFT JOIN activity_log_lines l ON l.account_id = e.account_id AND l.entry_id = e.id
        WHERE e.account_id = $1 AND e.principal_id = $2 GROUP BY e.account_id, e.id, e.at ORDER BY e.at, e.id`,
      [accountId, principalId],
    );
    return rows.map((row) => ({ action: row.action, by: row.by, onBehalfOf: row.on_behalf_of, names: row.names }));
  }

  describe("an Operator in the install's own Account", () => {
    it("takes each of the eight with no customer's approval, whether the database knows them as a User of the staff realm (signed in on its host, over REST) or as no User; each write is logged in the install's own Account under their name", async () => {
      const unknownId = `staff-${newId()}`;
      const unknown = by(h.staffOperator({ userId: unknownId }).driver('internal'));
      const user = await staffUser();
      const seen = {
        'guard: the Operator holds no approval': said(await unknown('users.list', {})),
        'an Operator the database knows as no User': await cycle(unknown, INSTALL_RETURN),
        'a User of the staff realm, signed in on its host': await cycle(by(user.rest), INSTALL_RETURN),
      };
      expect(seen).toEqual({
        'guard: the Operator holds no approval': NO_APPROVAL,
        'an Operator the database knows as no User': each('ok'),
        'a User of the staff realm, signed in on its host': each('ok'),
      });
      const WRITES = ['relay-connection.start', 'relay-connection.finish', 'relay-connection.switch', 'relay-backups.start', 'relay-backups.delete', 'relay-connection.disconnect'];
      const wrote = async (id: string) => (await entries(install().accountId, id)).filter((e) => e.by === 'operator' && WRITES.includes(e.action)).map((e) => e.action);
      expect({ unknown: await wrote(unknownId), user: await wrote(user.id) }).toEqual({ unknown: WRITES, user: WRITES });
    }, 5 * MINUTE);
  });

  describe("an Operator in a customer's Account", () => {
    it('is refused each of the eight, with no approval, with read and with change access to a Sub-account or to the whole Account, at Account scope and in a Sub-account, in the first-run Account and in another; is told nothing by get, and changes nothing', async () => {
      const none = h.operator('Harbor', { approved: false }).access.id;
      const noneJuniper = h.operator('Juniper', { approved: false }).access.id;
      const readAcme = await approved('Harbor', ['Acme'], 'read');
      const changeAcme = await approved('Harbor', ['Acme'], 'read-write');
      const readAll = await approved('Harbor', ALL_OF_HARBOR, 'read');
      const changeAll = await approved('Harbor', ALL_OF_HARBOR, 'read-write');
      const changeJuniper = await approved('Juniper', ['Juniper'], 'read-write');
      expect({
        'no approval, a Contact list': said(await operatorIn(none, 'Harbor', 'Acme')('contacts.list', {})),
        'read access to Acme, a Contact list': code(await operatorIn(readAcme, 'Harbor', 'Acme')('contacts.list', {})),
        "change access to the whole of Harbor, the Account's staff": code(await operatorIn(changeAll, 'Harbor', null)('users.list', {})),
        "change access to the whole of Juniper, the Account's staff": code(await operatorIn(changeJuniper, 'Juniper', null)('users.list', {})),
      }).toEqual({
        'no approval, a Contact list': NO_APPROVAL,
        'read access to Acme, a Contact list': 'ok',
        "change access to the whole of Harbor, the Account's staff": 'ok',
        "change access to the whole of Juniper, the Account's staff": 'ok',
      });

      const placed: [string, Call, 'the Account' | 'a Sub-account'][] = [
        ['Harbor, no approval, at Account scope', operatorIn(none, 'Harbor', null), 'the Account'],
        ['Harbor, no approval, in Acme', operatorIn(none, 'Harbor', 'Acme'), 'a Sub-account'],
        ['Harbor, read access to Acme, at Account scope', operatorIn(readAcme, 'Harbor', null), 'the Account'],
        ['Harbor, read access to Acme, in Acme', operatorIn(readAcme, 'Harbor', 'Acme'), 'a Sub-account'],
        ['Harbor, change access to Acme, at Account scope', operatorIn(changeAcme, 'Harbor', null), 'the Account'],
        ['Harbor, change access to Acme, in Acme', operatorIn(changeAcme, 'Harbor', 'Acme'), 'a Sub-account'],
        ['Harbor, read access to the whole Account, at Account scope', operatorIn(readAll, 'Harbor', null), 'the Account'],
        ['Harbor, read access to the whole Account, in Acme', operatorIn(readAll, 'Harbor', 'Acme'), 'a Sub-account'],
        ['Harbor, change access to the whole Account, at Account scope', operatorIn(changeAll, 'Harbor', null), 'the Account'],
        ['Harbor, change access to the whole Account, in Acme', operatorIn(changeAll, 'Harbor', 'Acme'), 'a Sub-account'],
        ['Juniper, no approval, at Account scope', operatorIn(noneJuniper, 'Juniper', null), 'the Account'],
        ['Juniper, change access to the whole Account, at Account scope', operatorIn(changeJuniper, 'Juniper', null), 'the Account'],
        ['Juniper, change access to the whole Account, in its Sub-account', operatorIn(changeJuniper, 'Juniper', 'Juniper'), 'a Sub-account'],
      ];
      const inputs = await ready();
      const naming = { ...inputs };
      for (const tool of EIGHT) naming[tool] = { ...inputs[tool], accountId: install().accountId, subAccountId: null };
      const before = await snapshot();
      const seen: Record<string, unknown> = {};
      const expected: Record<string, unknown> = {};
      for (const [label, call, at] of placed) {
        seen[label] = { ...(await takes(call, inputs)), get: await told(call) };
        expected[label] = { ...each(at === 'the Account' ? ELSEWHERE : accountLevel), get: 'nothing' };
      }
      const named = await takes(operatorIn(changeAll, 'Harbor', null), naming);
      seen["Harbor, change access to the whole Account, naming the install's own Account in each input"] = Object.fromEntries(
        Object.entries(named).map(([tool, answer]) => [tool, /^invalid_input: .*accountId.*subAccountId/.test(String(answer)) ? 'refused: names fields it does not take' : answer]),
      );
      expected["Harbor, change access to the whole Account, naming the install's own Account in each input"] = Object.fromEntries(EIGHT.map((tool) => [tool, 'refused: names fields it does not take']));
      expect(seen).toEqual(expected);
      expect((await snapshot()) === before ? 'unchanged' : 'changed', "the install's connection, keys, backups and logs").toBe('unchanged');
      expect(said(await owner().call('relay-connection.finish', inputs['relay-connection.finish']))).toBe('ok');
    }, 5 * MINUTE);
  });

  describe('the pass and a call made inside another', () => {
    it('none of the eight calls, includes or performs another tool, and no registered tool includes one of the eight or runs it as a platform job', () => {
      const tools = h.registry.tools;
      const eight = tools.filter((t) => (EIGHT as readonly string[]).includes(t.name));
      expect(eight.map((t) => ({ tool: t.name, calls: t.calls ?? null, includes: t.includes ?? null, platformCalls: t.platformCalls ?? null, performs: t.performs === undefined ? null : 'declared', nestedAuthority: t.nestedAuthority ?? null })).sort((a, b) => a.tool.localeCompare(b.tool))).toEqual(
        [...EIGHT].sort().map((tool) => ({ tool, calls: null, includes: null, platformCalls: null, performs: null, nestedAuthority: null })),
      );
      const reaching = tools.filter((t) => [...(t.includes ?? []), ...(Array.isArray(t.calls) ? (t.calls as readonly string[]) : []), ...(t.platformCalls ?? [])].some((name) => (EIGHT as readonly string[]).includes(name))).map((t) => t.name);
      expect(reaching, 'tools that name one of the eight in includes, calls or platformCalls').toEqual([]);
    });

    it("an Operator is refused one of the eight called inside another tool in a customer's Account on the flag, takes each inside an Operator's own tool in the install's own Account, and gets no pass for another tool called inside one that carries the flag", async () => {
      const changeAll = await approved('Harbor', ALL_OF_HARBOR, 'read-write');
      const inHarbor = operatorIn(changeAll, 'Harbor', null);
      const here = staff();
      const inputs = await ready();
      const backupKept = String(inputs['relay-backups.delete']['id']);
      const before = await snapshot();
      const inside =
        (call: Call, outer: string): Call =>
        (tool, input) =>
          call(outer, { name: tool, input });
      const others: [string, Record<string, unknown>][] = [
        ['users.list', {}],
        ['roles.list', {}],
        ['brands.list', {}],
        ['wallet.get', {}],
        ['wallet.topups.create', { amount: { amountMicros: 5_000_000, currency: 'USD' } }],
      ];
      const riding: Record<string, string> = {};
      for (const [tool, input] of others) riding[tool] = said(await here(FLAGGED_CALL, { name: tool, input }));
      const refused = {
        "in Harbor, with change access to the whole Account, through tools.call: guard, a read the access covers": code(await inHarbor('tools.call', { name: 'users.list', input: {} })),
        'in Harbor, with change access to the whole Account, through tools.call': await takes(inside(inHarbor, 'tools.call'), inputs),
        "in the install's own Account, a flagged tool: guard, the flag lets it in": code(await here(FLAGGED_CALL, { name: 'relay-connection.get', input: {} })),
        "in the install's own Account, a flagged tool calling a tool outside the eight": riding,
      };
      const unchanged = (await snapshot()) === before ? 'unchanged' : 'changed';
      const taken = {
        "in the install's own Account, through an Operator's own tool: guard, the tool is theirs to call": code(await here(OWN_WORK_CALL, { name: 'relay-connection.get', input: {} })),
        "in the install's own Account, through an Operator's own tool": await takes(inside(here, OWN_WORK_CALL), inputs),
      };
      expect({ ...refused, ...taken }).toEqual({
        "in Harbor, with change access to the whole Account, through tools.call: guard, a read the access covers": 'ok',
        'in Harbor, with change access to the whole Account, through tools.call': each(ELSEWHERE),
        "in the install's own Account, a flagged tool: guard, the flag lets it in": 'ok',
        "in the install's own Account, a flagged tool calling a tool outside the eight": Object.fromEntries(others.map(([tool]) => [tool, NO_APPROVAL])),
        "in the install's own Account, through an Operator's own tool: guard, the tool is theirs to call": 'ok',
        "in the install's own Account, through an Operator's own tool": each('ok'),
      });
      expect(unchanged, "the install's connection, keys, backups and logs, by the refused ways").toBe('unchanged');
      expect({ connected: await connected(), backupKept: h.fakes.relay.files.kept.has(backupKept) }, "what the Operator's own tool did").toEqual({ connected: false, backupKept: false });
    }, 5 * MINUTE);
  });

  describe('outside the eight', () => {
    it("an Operator with no approval is refused a sample of tools that do not declare the flag as before it existed, in Harbor, in Acme and in the install's own Account", async () => {
      const none = h.operator('Harbor', { approved: false }).access.id;
      const cedar = h.world.subAccount('Cedar');
      const sample: [string, Record<string, unknown>][] = [
        ['contacts.create', { firstName: `Not theirs to add ${tag()}` }],
        ['wallet.topups.create', { amount: { amountMicros: 5_000_000, currency: 'USD' } }],
        ['own-providers.connect', { kind: 'email', provider: 'mailgun', keys: { apiKey: 'key-0123456789abcdef' }, accepted: { wordingVersion: '2026-11' } }],
        ['users.invite', { email: `not-theirs-${tag()}@example.com`, role: { builtIn: 'user' } }],
        ['clients.delete', { id: cedar.id, confirmName: cedar.name }],
        ['payments.refunds.create', { paymentId: newId() }],
      ];
      expect(sample.map(([tool]) => ({ tool, flagged: h.registry.get(tool)?.operatorOwn ?? false, module: h.registry.get(tool)?.permission.module })), 'guard: the sample declares no flag and is of no module of the Operators').toEqual([
        { tool: 'contacts.create', flagged: false, module: 'contacts' },
        { tool: 'wallet.topups.create', flagged: false, module: 'billing' },
        { tool: 'own-providers.connect', flagged: false, module: 'settings' },
        { tool: 'users.invite', flagged: false, module: 'users' },
        { tool: 'clients.delete', flagged: false, module: 'clients' },
        { tool: 'payments.refunds.create', flagged: false, module: 'payments' },
      ]);
      const places: [string, Call][] = [
        ['in Harbor, at Account scope', operatorIn(none, 'Harbor', null)],
        ['in Acme', operatorIn(none, 'Harbor', 'Acme')],
        ["in the install's own Account", staff()],
      ];
      const seen: Record<string, Record<string, string>> = {};
      for (const [place, call] of places) {
        const out: Record<string, string> = {};
        for (const [tool, input] of sample) out[tool] = said(await call(tool, input));
        seen[place] = out;
      }
      const IN_A_SUB_ACCOUNT = (tool: string) => `invalid_input: ${tool} runs in a Sub-account; choose one.`;
      const AT_ACCOUNT_SCOPE = {
        'contacts.create': IN_A_SUB_ACCOUNT('contacts.create'),
        'wallet.topups.create': NO_APPROVAL,
        'own-providers.connect': SENSITIVE,
        'users.invite': SENSITIVE,
        'clients.delete': SENSITIVE,
        'payments.refunds.create': IN_A_SUB_ACCOUNT('payments.refunds.create'),
      };
      expect(seen).toEqual({
        'in Harbor, at Account scope': AT_ACCOUNT_SCOPE,
        'in Acme': {
          'contacts.create': NO_APPROVAL,
          'wallet.topups.create': accountLevel('wallet.topups.create'),
          'own-providers.connect': NO_APPROVAL,
          'users.invite': NO_APPROVAL,
          'clients.delete': accountLevel('clients.delete'),
          'payments.refunds.create': NO_APPROVAL,
        },
        "in the install's own Account": AT_ACCOUNT_SCOPE,
      });
    }, 5 * MINUTE);
  });

  describe('a User', () => {
    it('who does not hold settings: manage-settings is refused each of the eight by the roles check over REST, the CLI and MCP, in the first-run Account and in a customer\'s, at Account scope, in a Sub-account and through tools.call; is told nothing by get, and changes nothing', async () => {
      const inputs = await ready();
      const before = await snapshot();
      const ways = (name: string): [string, Call][] => [
        [`${name}, over REST`, by(h.as(name).driver('rest'))],
        [`${name}, over the CLI`, by(h.as(name).driver('cli'))],
        [`${name}, over MCP`, by(h.assistant(name).driver('mcp'))],
      ];
      const sam = h.as('Sam').driver('rest');
      const placed: [string, Call][] = [...ways('Sam'), ...ways('Acme Admin'), ...ways('Juniper Admin')];
      const seen: Record<string, unknown> = {};
      for (const [label, call] of placed) seen[label] = { ...(await takes(call, inputs)), get: await told(call) };
      seen['Sam, over REST, through tools.call'] = await takes((tool, input) => sam.call('tools.call', { name: tool, input }), inputs);
      seen['Sam in Acme, over REST'] = await takes(by(h.as('Sam', { subAccount: 'Acme' }).driver('rest')), inputs);
      const NO_RIGHT = each('forbidden: Your Role does not allow you to change Settings.');
      const noRole = (reaches: string) => ({ ...each(`forbidden: You have no Role at Account level. You can work in ${reaches}: open it instead.`), get: 'nothing' });
      const FOR_ONE_WITHOUT = { ...each(AGENT_NO_RIGHT), get: 'nothing' };
      expect(seen).toEqual({
        'Sam, over REST': { ...NO_RIGHT, get: 'nothing' },
        'Sam, over the CLI': { ...NO_RIGHT, get: 'nothing' },
        'Sam, over MCP': FOR_ONE_WITHOUT,
        'Sam, over REST, through tools.call': NO_RIGHT,
        'Acme Admin, over REST': noRole('Acme'),
        'Acme Admin, over the CLI': noRole('Acme'),
        'Acme Admin, over MCP': FOR_ONE_WITHOUT,
        'Juniper Admin, over REST': noRole('Juniper'),
        'Juniper Admin, over the CLI': noRole('Juniper'),
        'Juniper Admin, over MCP': FOR_ONE_WITHOUT,
        'Sam in Acme, over REST': each(accountLevel),
      });
      expect((await snapshot()) === before ? 'unchanged' : 'changed', "the install's connection, keys, backups and logs").toBe('unchanged');
      expect(said(await owner().call('relay-connection.finish', inputs['relay-connection.finish']))).toBe('ok');
    }, 5 * MINUTE);

    it("who holds settings: manage-settings in a customer's Account that is not the first-run Account (its Owner, and a User whose Role holds that right alone) is refused each of the eight over REST and the CLI, is told nothing by get, and changes nothing", async () => {
      await settingsOnly(JUNIPER_OWNER, 'Juniper User');
      const OWN_PROVIDER = { kind: 'email', provider: 'mailgun', keys: { apiKey: 'key-0123456789abcdef' }, accepted: { wordingVersion: '2026-11' } };
      const holds = async (driver: Driver): Promise<string> => {
        const made = await driver.call('own-providers.connect', OWN_PROVIDER);
        if (made.ok) ok(await driver.call('own-providers.disconnect', { id: (made.data as { id: string }).id }), 'disconnecting the own provider again');
        return code(made);
      };
      const inputs = await ready();
      const before = await snapshot();
      const seen: Record<string, unknown> = {};
      for (const name of [JUNIPER_OWNER, 'Juniper User']) {
        seen[`${name}: guard, changes Juniper's own provider settings`] = await holds(h.as(name).driver('rest'));
        for (const driver of h.as(name).drivers) seen[`${name}, over ${driver.surface}`] = { ...(await takes(by(driver), inputs)), get: await told(by(driver)) };
      }
      const REFUSED = { ...each(HELD), get: 'nothing' };
      expect(seen).toEqual({
        "Owner of Juniper: guard, changes Juniper's own provider settings": 'ok',
        'Owner of Juniper, over rest': REFUSED,
        'Owner of Juniper, over cli': REFUSED,
        "Juniper User: guard, changes Juniper's own provider settings": 'ok',
        'Juniper User, over rest': REFUSED,
        'Juniper User, over cli': REFUSED,
      });
      expect((await snapshot()) === before ? 'unchanged' : 'changed', "the install's connection, keys, backups and logs").toBe('unchanged');
      expect(said(await owner().call('relay-connection.finish', inputs['relay-connection.finish']))).toBe('ok');
    }, 5 * MINUTE);
  });

  describe('an assistant', () => {
    it("takes the eight for the first-run Account's Owner, and is refused each for a customer's Owner, for a User without the right and for an Operator; the refused change nothing", async () => {
      const reached: Record<string, unknown> = {};
      ok(await owner().call('relay-connection.disconnect', {}), 'starting from an install connected to none');
      reached['a Connected assistant'] = await cycle(by(h.assistant(OWNER).driver('mcp')), RETURN);
      const [inApp] = h.inAppAssistant(OWNER).drivers;
      if (!inApp) throw new Error('the in-app assistant has no driver');
      reached['the in-app assistant'] = await cycle(by(inApp), RETURN);
      expect(reached, "for the first-run Account's Owner").toEqual({ 'a Connected assistant': each('ok'), 'the in-app assistant': each('ok') });

      const operator = await staffUser();
      const at = install();
      const grant = h.grants.add({ accountId: at.accountId, brandId: at.id, sponsorId: operator.id, subAccountId: null });
      const forOperator = (kind: 'connected-assistant' | 'in-app-assistant'): Call =>
        as({ accountId: at.accountId, subAccountId: null, principal: { kind, id: grant.id, onBehalfOf: operator.id }, permissionVersion: operator.version }, kind === 'in-app-assistant' ? 'in-app-assistant' : 'mcp');
      const internal = (name: string): Call => {
        const [driver] = h.inAppAssistant(name).drivers;
        if (!driver) throw new Error('the in-app assistant has no driver');
        return by(driver);
      };
      const placed: [string, Call][] = [
        ["Juniper's Owner, a Connected assistant", by(h.assistant(JUNIPER_OWNER).driver('mcp'))],
        ["Juniper's Owner, the in-app assistant", internal(JUNIPER_OWNER)],
        ['Sam, a Connected assistant', by(h.assistant('Sam').driver('mcp'))],
        ['Sam, the in-app assistant', internal('Sam')],
        ["an Operator, a Connected assistant in the install's own Account", forOperator('connected-assistant')],
        ["an Operator, the in-app assistant in the install's own Account", forOperator('in-app-assistant')],
      ];
      const inputs = await ready();
      const before = await snapshot();
      const seen: Record<string, unknown> = {};
      for (const [label, call] of placed) seen[label] = { ...(await takes(call, inputs)), get: await told(call) };
      const REFUSED = { ...each(HELD), get: 'nothing' };
      const NO_RIGHT = { ...each(AGENT_NO_RIGHT), get: 'nothing' };
      expect(seen).toEqual({
        "Juniper's Owner, a Connected assistant": REFUSED,
        "Juniper's Owner, the in-app assistant": REFUSED,
        'Sam, a Connected assistant': NO_RIGHT,
        'Sam, the in-app assistant': NO_RIGHT,
        "an Operator, a Connected assistant in the install's own Account": REFUSED,
        "an Operator, the in-app assistant in the install's own Account": REFUSED,
      });
      expect((await snapshot()) === before ? 'unchanged' : 'changed', "the install's connection, keys, backups and logs").toBe('unchanged');
    }, 5 * MINUTE);
  });

  describe('every other kind of principal', () => {
    it("in the first-run Account is refused each of the eight before any check: the Owner's Routine, a key or App, a workflow and its AI step, a Live AI agent, an Import, a Member, a visitor, a provider's event and the platform's own job; they change nothing", async () => {
      const inputs = await ready();
      const before = await snapshot();
      const harbor = h.world.account('Harbor').id;
      const [routine] = h.routine(OWNER).drivers;
      if (!routine) throw new Error('a Routine has no driver');
      const hand = (kind: TenantContext['principal']['kind'], surface: Surface): Call => as({ accountId: harbor, subAccountId: null, principal: { kind, id: newId() }, permissionVersion: 1 }, surface);
      const placed: [string, Call][] = [
        ["the Owner's Routine", by(routine)],
        ['a key or App', hand('app', 'rest')],
        ['a workflow', hand('workflow', 'workflow')],
        ["a workflow's AI step", hand('workflow-ai-step', 'workflow')],
        ['a Live AI agent', hand('live-ai-agent', 'workflow')],
        ['an Import', hand('import', 'rest')],
        ['a Member', hand('member', 'web')],
        ['a visitor', hand('visitor', 'web')],
        ["a provider's event", hand('provider', 'rest')],
        ["the platform's own job", hand('system', 'workflow')],
      ];
      const notTheirs = (o: Outcome): string =>
        o.ok ? 'ok' : o.error.code === 'forbidden' && /may not call relay-|^Platform jobs do not call tools\.$|^Provider events arrive signed/.test(o.error.message) ? 'not theirs to call' : said(o);
      const seen: Record<string, unknown> = {};
      for (const [label, call] of placed) seen[label] = await takes(call, inputs, notTheirs);
      expect(seen).toEqual(Object.fromEntries(placed.map(([label]) => [label, each('not theirs to call')])));
      expect((await snapshot()) === before ? 'unchanged' : 'changed', "the install's connection, keys, backups and logs").toBe('unchanged');
      expect(said(await owner().call('relay-connection.finish', inputs['relay-connection.finish']))).toBe('ok');
    }, 5 * MINUTE);
  });

  describe('the place a call from the first-run Account runs in', () => {
    it("is named for the User who called, and for their assistant beside them when one called; only the six writes of the eight ever run in it, and only for a User of the first-run Account who holds the right", async () => {
      const at = install().accountId;
      const harbor = h.world.account('Harbor').id;
      const ownerId = h.world.user(OWNER).id;
      const adminId = h.world.user(HARBOR_ADMIN).id;
      const place = (userId: string) => `install-owner:${userId}`;
      const mark = async (accountId: string, id: string) => (await entries(accountId, id)).length;
      ok(await owner().call('relay-connection.disconnect', {}), 'starting from an install connected to none');

      const from = { install: await mark(at, place(ownerId)), harbor: await mark(harbor, ownerId) };
      expect(await cycle(by(owner()), RETURN), 'the Owner takes each of the eight').toEqual(each('ok'));
      const CONNECTION = ['platform.relay-connection'];
      const BACKUP = ['platform.relay-backup'];
      const kindOf = (action: string) => (action.startsWith('relay-backups.') ? BACKUP : CONNECTION);
      expect({
        "the install's own log, by install-owner:<the Owner>": (await entries(at, place(ownerId))).slice(from.install),
        "Harbor's log, by the Owner": (await entries(harbor, ownerId)).slice(from.harbor).filter((e) => (EIGHT as readonly string[]).includes(e.action)),
      }).toEqual({
        "the install's own log, by install-owner:<the Owner>": THROUGH.map((action) => ({ action, by: 'operator', onBehalfOf: null, names: kindOf(action) })),
        "Harbor's log, by the Owner": THROUGH.map((action) => ({ action, by: 'user', onBehalfOf: null, names: CONNECTION })),
      });

      const assistant = h.assistant(OWNER);
      const fromAssistant = await mark(at, place(ownerId));
      const assistantPlace = `${place(ownerId)}:connected-assistant:${assistant.grant.id}`;
      const fromAssistantPlace = await mark(at, assistantPlace);
      expect(await cycle(by(assistant.driver('mcp')), RETURN), "the Owner's Connected assistant takes each of the eight").toEqual(each('ok'));
      expect({
        'by install-owner:<the Owner>': (await entries(at, place(ownerId))).slice(fromAssistant).map((e) => e.action),
        'by install-owner:<the Owner>:connected-assistant:<the Grant>': (await entries(at, assistantPlace)).slice(fromAssistantPlace).map((e) => e.action),
        'by install-owner:<the Grant>': (await entries(at, place(assistant.grant.id))).length,
        "Harbor's log, by the assistant for the Owner": (await entries(harbor, assistant.grant.id)).filter((e) => THROUGH.includes(e.action)).map((e) => `${e.action} by ${e.by} for ${e.onBehalfOf === ownerId ? 'the Owner' : String(e.onBehalfOf)}`),
      }).toEqual({
        'by install-owner:<the Owner>': [],
        'by install-owner:<the Owner>:connected-assistant:<the Grant>': THROUGH,
        'by install-owner:<the Grant>': 0,
        "Harbor's log, by the assistant for the Owner": THROUGH.map((action) => `${action} by connected-assistant for the Owner`),
      });

      await settingsOnly(OWNER, HARBOR_ADMIN);
      try {
        expect(await cycle(by(h.as(HARBOR_ADMIN).driver('rest')), RETURN), 'a User of Harbor whose Role holds the right alone takes each of the eight').toEqual(each('ok'));
      } finally {
        await h.roles.assign(await h.tenant(OWNER, null), adminId, { builtIn: 'admin' });
      }
      expect((await entries(at, place(adminId))).map((e) => e.action)).toEqual(THROUGH);

      const { rows } = await h.pools.admin.query<{ id: string; action: string }>("SELECT DISTINCT principal_id AS id, action FROM activity_log WHERE principal_id LIKE 'install-owner:%' ORDER BY 1, 2");
      const known = (id: string): string =>
        id === place(ownerId)
          ? 'the Owner'
          : id === place(adminId)
            ? "Harbor's Admin"
            : id.startsWith(`${place(ownerId)}:connected-assistant:`)
              ? "the Owner's Connected assistant"
              : id.startsWith(`${place(ownerId)}:in-app-assistant:`)
                ? "the Owner's in-app assistant"
                : id;
      expect({
        accounts: (await h.pools.admin.query<{ id: string }>("SELECT DISTINCT account_id::text AS id FROM activity_log WHERE principal_id LIKE 'install-owner:%'")).rows.map((row) => (row.id === at ? "the install's own" : row.id)),
        who: [...new Set(rows.map((row) => known(row.id)))].sort(),
        actions: [...new Set(rows.map((row) => row.action))].sort(),
      }).toEqual({ accounts: ["the install's own"], who: ["Harbor's Admin", 'the Owner', "the Owner's Connected assistant", "the Owner's in-app assistant"], actions: [...THROUGH].sort() });
    }, 5 * MINUTE);

    it("made by hand, is refused what any Operator with no approval is refused, in the install's own Account and in its User's own Account, though its User is that Account's Owner", async () => {
      const id = `install-owner:${h.world.user(OWNER).id}`;
      const here = staff(id);
      const inHarbor = operatorIn(id, 'Harbor', null);
      const cedar = h.world.subAccount('Cedar');
      const asked: [string, Record<string, unknown>][] = [
        ['users.list', {}],
        ['roles.list', {}],
        ['wallet.get', {}],
        ['wallet.topups.create', { amount: { amountMicros: 5_000_000, currency: 'USD' } }],
        ['clients.delete', { id: cedar.id, confirmName: cedar.name }],
      ];
      const seen: Record<string, Record<string, string>> = { "in the install's own Account": {}, "in Harbor, its User's own Account": {} };
      for (const [tool, input] of asked) {
        seen["in the install's own Account"] = { ...seen["in the install's own Account"], [tool]: said(await here(tool, input)) };
        seen["in Harbor, its User's own Account"] = { ...seen["in Harbor, its User's own Account"], [tool]: said(await inHarbor(tool, input)) };
      }
      const REFUSED = { 'users.list': NO_APPROVAL, 'roles.list': NO_APPROVAL, 'wallet.get': NO_APPROVAL, 'wallet.topups.create': NO_APPROVAL, 'clients.delete': SENSITIVE };
      expect(seen).toEqual({ "in the install's own Account": REFUSED, "in Harbor, its User's own Account": REFUSED });
      expect(code(await owner().call('users.list', {})), "guard: the Owner reads Harbor's staff").toBe('ok');
    }, 5 * MINUTE);
  });

  describe('Cloud overview', () => {
    const inputs = (): Record<string, object> => ({
      'cloud.accounts.list': {},
      'cloud.accounts.get': { accountId: h.world.account('Harbor').id },
      'cloud.stuck.list': {},
      'cloud.partners.list': { from: '2026-01-01T00:00:00Z', to: '2027-01-01T00:00:00Z' },
    });

    it('denies Users, assistants, Operators in customer Accounts and Sub-account sessions', async () => {
      const outside = await approved('Harbor', ['Acme'], 'read');
      for (const [name, input] of Object.entries(inputs())) {
        expect(code(await owner().call(name, input)), name).toBe('unknown_tool');
        expect(code(await h.assistant(OWNER).driver('mcp').call(name, input)), name).toBe('unknown_tool');
        expect(said(await operatorIn(outside, 'Harbor', null)(name, input)), name).toBe(ELSEWHERE);
        const scoped = as({ accountId: install().accountId, subAccountId: h.world.subAccount('Acme').id, principal: { kind: 'operator', id: outside }, permissionVersion: 1 });
        expect(said(await scoped(name, input)), name).toBe(accountLevel(name));
        expect(said(await operatorIn(outside, 'Harbor', 'Acme')(name, input)), name).toBe(accountLevel(name));
        expect(code(await staff()(name, { ...input, limit: 101 }))).toBe('invalid_input');
      }
      expect(code(await staff()('cloud.contacts.read', { ids: [h.world.subAccount('Acme').id] }))).toBe('not_found');
    });

    it('keeps Sub-accounts separate and logs just the staff reads without any customer content', async () => {
      const operator = newId();
      const read = staff(operator);
      const marker = `private-${tag()}`;
      const harbor = h.world.account('Harbor').id;
      const acme = h.world.subAccount('Acme').id;
      ok(await h.as(OWNER, { subAccount: 'Acme' }).driver('rest').call('contacts.create', { firstName: marker, email: `${marker}@example.org` }), 'adding private content');
      const answers: Record<string, unknown> = {};
      for (const [name, input] of Object.entries(inputs())) answers[name] = ok(await read(name, input), name);
      expect(JSON.stringify(answers)).not.toContain(marker);
      const detail = answers['cloud.accounts.get'] as { account: { id: string }; subAccounts: { id: string; activityCounts: { userActions: number } }[] };
      expect(detail.account.id).toBe(harbor);
      expect(detail.subAccounts.map((s) => s.id)).toEqual(ALL_OF_HARBOR.map((s) => h.world.subAccount(s).id).sort());
      expect(detail.subAccounts.find((s) => s.id === acme)?.activityCounts.userActions).toBeGreaterThan(0);
      const logged = await h.pools.admin.query<{ account_id: string; action: string }>(
        `SELECT e.*, (SELECT json_agg(l) FROM activity_log_lines l WHERE l.account_id=e.account_id AND l.entry_id=e.id) AS lines
           FROM activity_log e WHERE e.principal_id=$1 ORDER BY e.action`, [operator]);
      expect(logged.rows.map((r) => r.action)).toEqual(Object.keys(inputs()).sort());
      expect(logged.rows.every((r) => r.account_id === install().accountId)).toBe(true);
      expect(JSON.stringify(logged.rows)).not.toContain(marker);
    });
  });

  describe('the tools that carry the flag', () => {
    const CLOUD = ['cloud.accounts.list', 'cloud.accounts.get', 'cloud.stuck.list', 'cloud.partners.list',
      ...['billing', 'wallet', 'calendars', 'contacts', 'conversations', 'email', 'marketing', 'phone', 'workflows'].map((m) => `cloud.${m}.read`)];
    const OPERATOR_PAGE = ['accounts.list', 'wallet.promotional.grant'];
    const HOLDS = ['operations.holds.clear', 'operations.holds.list', 'operations.holds.put', 'email.platform-mail.remove'];
    const PREFERENCES = ['notifications.preferences.get', 'notifications.preferences.set'];
    const MODERATION = ['sites.projects.review', 'sites.projects.suspend'];
    const RIGHT: Record<string, string> = {
      'notifications.preferences.get': 'contacts: view',
      'notifications.preferences.set': 'contacts: view',
      'sites.projects.review': 'operations: view',
      'sites.projects.suspend': 'operations: edit',
      'operations.holds.list': 'operations: view',
      'operations.holds.put': 'operations: edit',
      'operations.holds.clear': 'operations: edit',
      'email.platform-mail.remove': 'operations: edit',
      'accounts.workspace-address.check': 'users: create',
      ...Object.fromEntries(CLOUD.map((tool) => [tool, 'cloud: view'])),
      'accounts.list': 'operations: view',
      'wallet.promotional.grant': 'operations: edit',
    };
    const REVIEWED = [...EIGHT, 'relay-payments.open', ...HOLDS, 'accounts.workspace-address.check', ...OPERATOR_PAGE, ...CLOUD, ...PREFERENCES, ...MODERATION];
    it('are exactly the reviewed tools, each listing the Operator, never sensitive, at its reviewed scope and with its reviewed right', () => {
      const flagged = h.registry.tools.filter((t) => t.operatorOwn === true);
      expect(flagged.map((t) => t.name).sort(), 'the tools that declare operatorOwn').toEqual([...REVIEWED].sort());
      expect(flagged.map((t) => ({ tool: t.name, operator: t.principals.includes('operator'), sensitive: t.sensitive, scope: t.scope, right: `${t.permission.module}: ${t.permission.action}` })).sort((a, b) => a.tool.localeCompare(b.tool))).toEqual(
        [...REVIEWED].sort().map((tool) => ({ tool, operator: true, sensitive: false, scope: HOLDS.includes(tool) || PREFERENCES.includes(tool) ? 'either' : 'account', right: RIGHT[tool] ?? 'settings: manage-settings' })),
      );
    });

  });
});

describe('an install no first run made an Account on (our cloud)', () => {
  let h: Harness;
  beforeAll(async () => {
    h = await boot({ empty: true });
  }, 10 * MINUTE);
  afterAll(async () => {
    await h?.close();
  });

  const EXAMPLES: Inputs = {
    'relay-connection.start': { returnsTo: INSTALL_RETURN },
    'relay-connection.finish': { code: 'code-from-the-relay', state: 'state-from-connect-start' },
    'relay-connection.switch': { provider: 'email', through: 'own' },
    'relay-backups.start': backup().declared,
    'relay-backups.list': {},
    'relay-backups.fetch': { id: 'b_example' },
    'relay-backups.delete': { id: 'b_example' },
    'relay-connection.disconnect': {},
  };

  it("answers an Operator each of the eight as a tool that does not exist in the install's own Account and refuses each in a customer's on the flag, tells them nothing with get and keeps no connection", async () => {
    const at = h.world.install;
    if (!at) throw new Error("this database holds no install's own Account");
    const operator = `staff-${newId()}`;
    const call =
      (accountId: string): Call =>
      async (tool, input) =>
        (await h.runtime.run(tool, input, { tenant: { accountId, subAccountId: null, principal: { kind: 'operator', id: operator }, permissionVersion: 1 }, surface: 'web', operationId: randomUUID() })) as Outcome;
    const made = await call(at.accountId)('accounts.create', { name: `Dunmore ${tag()}`, ownerEmail: `owner-${tag()}@dunmore.example` });
    if (!made.ok) throw new Error(`creating a customer's Account: ${JSON.stringify(made.error)}`);
    const customer = (made.data as { id: string }).id;
    const seen: Record<string, Record<string, string>> = {};
    for (const [place, accountId] of [["the install's own Account", at.accountId], ["a customer's Account", customer]] as const) {
      const out: Record<string, string> = {};
      for (const tool of EIGHT) out[tool] = said(await call(accountId)(tool, EXAMPLES[tool]));
      const got = await call(accountId)('relay-connection.get', {});
      out['get'] = got.ok ? (isDeepStrictEqual(got.data, NOTHING) ? 'nothing' : JSON.stringify(got.data)) : said(got);
      seen[place] = out;
    }
    const missing = (o: string) => (o.startsWith('unknown_tool: ') ? 'unknown_tool' : o);
    expect({
      "the install's own Account": Object.fromEntries(Object.entries(seen["the install's own Account"] ?? {}).map(([tool, o]) => [tool, missing(o)])),
      "a customer's Account": seen["a customer's Account"],
    }).toEqual({ "the install's own Account": { ...each('unknown_tool'), get: 'nothing' }, "a customer's Account": { ...each(ELSEWHERE), get: 'nothing' } });
    const { rows } = await h.pools.admin.query<{ n: number }>("SELECT count(*)::int AS n FROM platform_objects WHERE kind IN ('relay-connection', 'relay-backup')");
    expect(rows[0]?.n, 'connection and backup objects kept').toBe(0);
  }, 5 * MINUTE);
});
