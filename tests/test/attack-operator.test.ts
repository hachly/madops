// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId, type TenantContext } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Outcome } from '../src/drivers.ts';
import { boot, type Harness } from '../src/index.ts';

let h: Harness;
let w: Record<'harbor' | 'juniper' | 'acme' | 'birch' | 'juniperSub', string>;
let ada: string;

beforeAll(async () => {
  h = await boot();
  w = {
    harbor: h.world.account('Harbor').id,
    juniper: h.world.account('Juniper').id,
    acme: h.world.subAccount('Acme').id,
    birch: h.world.subAccount('Birch').id,
    juniperSub: h.world.subAccount('Juniper').id,
  };
  ada = idOf(await h.as('Sam', { subAccount: 'Acme' }).driver('rest').call('contacts.create', { firstName: 'Ada', lastName: 'Lovelace', email: 'ada@example.com' }));
});
afterAll(async () => {
  await h.close();
});

function idOf(outcome: Outcome): string {
  if (!outcome.ok) throw new Error(`expected success, got ${JSON.stringify(outcome.error)}`);
  return (outcome.data as { id: string }).id;
}

const operatorCtx = (id: string, accountId: string, subAccountId: string | null): TenantContext => ({
  accountId,
  subAccountId,
  principal: { kind: 'operator', id },
  permissionVersion: 1,
});
const asOperator = async (id: string, accountId: string, subAccountId: string | null, tool: string, input: unknown): Promise<Outcome> =>
  (await h.runtime.run(tool, input, { tenant: operatorCtx(id, accountId, subAccountId), surface: 'web' })) as Outcome;

async function operatorWith(scope: 'read' | 'read-write', decision: 'approve' | 'decline' | null = 'approve', also: readonly string[] = []) {
  const op = h.operator('Harbor', { subAccount: 'Acme', approved: false });
  const subAccountIds = [w.acme, ...also.map((name) => h.world.subAccount(name).id)];
  const request = idOf(await op.driver('internal').call('operator-access.request', { subAccountIds, scope, hours: 4, reason: 'Looking into a support request.' }));
  if (decision !== null) {
    idOf(await h.as('Owner of Harbor').driver('rest').call('operator-access.decide', { id: request, decision }));
  }
  return { id: op.access.id, request, session: op.driver('internal') };
}

const operatorEntries = async (operatorId: string) =>
  (
    await h.pools.admin.query<{ action: string; sub_account_id: string | null; ids: string[] }>(
      `SELECT e.action, e.sub_account_id, array_remove(array_agg(l.record_id::text), NULL) AS ids
         FROM activity_log e LEFT JOIN activity_log_lines l ON l.account_id = e.account_id AND l.entry_id = e.id
        WHERE e.principal_kind = 'operator' AND e.principal_id = $1 GROUP BY e.id, e.action, e.sub_account_id`,
      [operatorId],
    )
  ).rows;

const refused = (outcome: Outcome, what: string) => expect(outcome.ok, `${what}: ${JSON.stringify(outcome)}`).toBe(false);

describe("an Operator in a customer's data", () => {
  it('is refused with no approval, a waiting one, a declined one, an expired one and a revoked one', async () => {
    const none = h.operator('Harbor', { subAccount: 'Acme', approved: false });
    refused(await none.driver('internal').call('contacts.get', { id: ada }), 'no approval');
    const waiting = await operatorWith('read', null);
    refused(await waiting.session.call('contacts.get', { id: ada }), 'an approval still waiting');
    const declined = await operatorWith('read', 'decline');
    refused(await declined.session.call('contacts.get', { id: ada }), 'a declined approval');
    const ended = h.operator('Harbor', { subAccount: 'Acme', subAccounts: ['Acme'], expiresAt: new Date(Date.now() - 60_000) });
    refused(await ended.driver('internal').call('contacts.get', { id: ada }), 'an expired approval');
    const revoked = await operatorWith('read');
    expect((await revoked.session.call('contacts.get', { id: ada })).ok, 'the approval works before it is revoked').toBe(true);
    idOf(await h.as('Owner of Harbor').driver('rest').call('operator-access.revoke', { id: revoked.request }));
    refused(await revoked.session.call('contacts.get', { id: ada }), 'a revoked approval');
    refused(await asOperator(revoked.id, w.harbor, null, 'contacts.list', {}), 'a revoked approval, at Account scope');
  });

  it("reaches neither another Sub-account nor another Account's Sub-account with an approval for Acme", async () => {
    const op = await operatorWith('read');
    const zygmunt = idOf(await h.as('Owner of Harbor', { subAccount: 'Birch' }).driver('rest').call('contacts.create', { firstName: 'Zygmunt' }));
    refused(await asOperator(op.id, w.harbor, w.birch, 'contacts.get', { id: zygmunt }), 'Birch');
    refused(await asOperator(op.id, w.harbor, w.birch, 'contacts.list', {}), 'Birch list');
    refused(await asOperator(op.id, w.juniper, w.juniperSub, 'contacts.list', {}), "Juniper's Sub-account");
    refused(await asOperator(op.id, w.juniper, null, 'contacts.list', {}), 'Juniper at Account scope');
    const atAccount = await asOperator(op.id, w.harbor, null, 'contacts.list', {});
    const seen = atAccount.ok ? (atAccount.data as { items: { id: string }[] }).items.map((c) => c.id) : [];
    expect(seen).not.toContain(zygmunt);
  });

  it('takes no write, export or sensitive action on a read approval, and none beyond create, edit and delete on a change approval', async () => {
    const read = await operatorWith('read');
    refused(await read.session.call('contacts.update', { id: ada, city: 'Lyon' }), 'an edit on a read approval');
    refused(await read.session.call('contacts.create', { firstName: 'Mallory' }), 'a create on a read approval');
    refused(await read.session.call('notes.add', { body: 'left by an Operator' }), 'a note on a read approval');
    const change = await operatorWith('read-write');
    expect((await change.session.call('contacts.update', { id: ada, city: 'Lyon' })).ok, 'an edit on a change approval').toBe(true);
    refused(await change.session.call('contacts.erase', { id: ada }), 'erasing a Contact on a change approval');
  });

  it("regression: an approval for one Sub-account opens the Account's own data (staff, Roles, Wallet, Brands) at Account scope", async () => {
    const op = await operatorWith('read');
    const answered: string[] = [];
    for (const tool of ['users.list', 'roles.list', 'wallet.get', 'brands.list']) {
      if ((await asOperator(op.id, w.harbor, null, tool, {})).ok) answered.push(tool);
    }
    expect(answered, 'Account-level reads answered on an approval that names Acme alone').toEqual([]);
  });
});

describe("an Operator's own work", () => {
  it('cannot approve its own access', async () => {
    const op = await operatorWith('read', null);
    refused(await op.session.call('operator-access.decide', { id: op.request, decision: 'approve' }), 'approving its own request');
    refused(await op.session.call('contacts.get', { id: ada }), 'reading Ada after trying');
  });

  it("reads the operations queue with no approval, and nothing of the customer's with it", async () => {
    const none = h.operator('Harbor', { subAccount: 'Acme', approved: false }).driver('internal');
    const queue = await none.call('wallet.reconciliation.list', {});
    expect(queue.ok, JSON.stringify(queue)).toBe(true);
    refused(await none.call('wallet.get', {}), "the Account's Wallet");
    refused(await none.call('wallet.reversals.create', { usageIds: [newId()], reason: 'test' }), 'a reversal with no approval');
    refused(await none.call('contacts.list', {}), 'the Contacts list');
  });
});

describe("an Operator's reads in the customer's Activity log", () => {
  it('logs a read of a Record by name, with what it answered, in its Sub-account', async () => {
    const op = await operatorWith('read');
    expect((await op.session.call('contacts.get', { id: ada })).ok).toBe(true);
    const got = await operatorEntries(op.id);
    expect(got.some((e) => e.action === 'contacts.get' && e.ids.includes(ada) && e.sub_account_id === w.acme), JSON.stringify(got)).toBe(true);
  });

  it('regression: an Operator read whose answer carries no top-level object id (an empty search, metrics, Needs attention) leaves no Activity log entry', async () => {
    const op = await operatorWith('read');
    const tries: [string, unknown][] = [
      ['contacts.list', { filter: { field: 'city', op: 'is', value: 'Nowhere' } }],
      ['metrics.list', {}],
      ['needs-attention.list', {}],
      ['conversations.list', {}],
    ];
    const unlogged: string[] = [];
    for (const [tool, input] of tries) {
      const before = (await operatorEntries(op.id)).length;
      const outcome = await op.session.call(tool, input);
      expect(outcome.ok, `${tool}: ${JSON.stringify(outcome)}`).toBe(true);
      if ((await operatorEntries(op.id)).length === before) unlogged.push(tool);
    }
    expect(unlogged, 'reads that answered and left no entry').toEqual([]);
  });
});

describe('an import', () => {
  it('takes no grant, sends nothing and writes no Account setup', async () => {
    const imp = h.importer('Acme').driver('internal');
    refused(await imp.call('grants.create', { clientId: 'https://assistant.example/x/client-metadata.json' }), 'an import connecting an assistant');
    refused(await imp.call('conversations.views.save', { name: 'Unread texts', filter: { unread: true, channel: 'sms' } }), 'an import saving a view');
  });

  it('regression: an import creates what is not history: a workflow, and a new spendable gift card', async () => {
    const imp = h.importer('Acme').driver('internal');
    const allowed: string[] = [];
    const tries: [string, unknown][] = [
      ['workflows.create', { name: 'Imported welcome', type: 'marketing' }],
      ['payments.gift-cards.issue', { amount: { amountMicros: 50_000_000, currency: 'USD' } }],
    ];
    for (const [tool, input] of tries) if ((await imp.call(tool, input)).ok) allowed.push(tool);
    expect(allowed).toEqual([]);
  });
});

describe('the database, attacked as the app role', () => {
  it('each Cloud projection checks the sealed caller independently of tool permissions', async () => {
    const client = await h.pools.app.connect();
    const owner = h.world.user('Owner of Harbor').id;
    const operator = await operatorWith('read');
    const staff = h.world.install;
    if (!staff) throw new Error('No staff realm');
    const calls = [
      'cloud_accounts(NULL,NULL,NULL,1)', 'cloud_sub_accounts(NULL,NULL,1)', 'cloud_activity(NULL,true,7)',
      'cloud_partners(now(),now(),NULL,NULL,1)', 'cloud_billing(NULL)', 'cloud_wallet(NULL)',
      'cloud_calendars(NULL)', 'cloud_contacts(NULL)', 'cloud_conversations(NULL,7)', 'cloud_email(NULL,7)',
      'cloud_marketing(NULL)', 'cloud_phone(NULL)', 'cloud_workflows(NULL)',
    ];
    try {
      for (const tenant of [
        [w.harbor, null, 'user', owner, null],
        [w.harbor, null, 'connected-assistant', newId(), owner],
        [w.harbor, null, 'operator', operator.id, null],
        [w.harbor, w.acme, 'operator', operator.id, null],
      ]) {
        await client.query('BEGIN');
        await client.query('SELECT tenancy.enter($1,$2,$3,$4,$5)', tenant);
        for (const call of calls) {
          await client.query('SAVEPOINT projection');
          await expect(client.query(`SELECT 1 FROM ${call}`), call).rejects.toMatchObject({ code: '42501' });
          await client.query('ROLLBACK TO projection');
        }
        await client.query('ROLLBACK');
      }
      await client.query('BEGIN');
      await expect(client.query("SELECT tenancy.enter($1,NULL,'operator',$2,$3)", [staff.accountId, operator.id, owner])).rejects.toMatchObject({ code: '42501' });
    } finally {
      await client.query('ROLLBACK');
      client.release();
    }
  });

  it('refuses hand-set Operator settings, and an Operator widening its own scope', async () => {
    const client = await h.pools.app.connect();
    try {
      await client.query('BEGIN');
      await client.query(`SELECT set_config('tenancy.account_id', $1, true), set_config('tenancy.sub_account_id', $2, true), set_config('tenancy.sub_account_ids', $3, true), set_config('tenancy.principal_kind', 'operator', true), set_config('tenancy.principal_id', 'op-forged', true)`, [w.harbor, w.acme, `{${w.acme}}`]);
      await expect(client.query('SELECT id FROM records')).rejects.toThrow();
      await client.query('ROLLBACK');
      await client.query('BEGIN');
      expect((await client.query(`SELECT tenancy.enter($1::uuid, NULL, 'operator', 'op-forged', NULL) AS s`, [w.harbor])).rows).toEqual([{ s: [] }]);
      await client.query(`SELECT set_config('tenancy.sub_account_ids', $1, true)`, [`{${w.acme}}`]);
      await expect(client.query('SELECT id FROM records')).rejects.toThrow();
      await client.query('ROLLBACK');
      await client.query('BEGIN');
      await client.query(`SELECT tenancy.enter($1::uuid, NULL, 'operator', 'op-forged', NULL)`, [w.harbor]);
      await expect(client.query(`INSERT INTO tenancy.operator_access (account_id, id, operator_id, sub_account_ids, expires_at) VALUES ($1, $2, 'op-forged', $3, now() + interval '1 day')`, [w.harbor, newId(), [w.acme]])).rejects.toThrow();
      await client.query('ROLLBACK');
      await client.query('BEGIN');
      await client.query(`SELECT tenancy.enter($1::uuid, NULL, 'operator', 'op-forged', NULL)`, [w.harbor]);
      await expect(client.query(`SELECT tenancy.operator_access_put($1::uuid, 'op-forged', $2::uuid[], now() + interval '1 day', false)`, [newId(), [w.acme]])).rejects.toThrow();
      await client.query('ROLLBACK');
    } finally {
      client.release();
    }
  });
});
