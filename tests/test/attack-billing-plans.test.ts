// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId, type TenantContext } from '@mados/shared';
import type pg from 'pg';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness, Outcome } from '../src/index.ts';
import { bootRecords, ok, rest, OWNER } from './attack-records.ts';
import { connectNumber, textIn } from './attack-conversations.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootRecords({ engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const say = (outcome: Outcome) => (outcome.ok ? 'ok' : outcome.error.code);

async function inTenant<T extends Record<string, unknown>>(tenant: TenantContext, text: string, values: unknown[] = []): Promise<T[] | string> {
  try {
    return (await h.db.withTenantClient(tenant, (c: pg.PoolClient) => c.query<T>(text, values))).rows;
  } catch (error) {
    return `refused: ${(error as Error).message}`;
  }
}

async function juniperBilling(): Promise<{ status: string; plan: string | null; credit: string }> {
  const { rows } = await h.pools.admin.query<{ status: string; plan: string | null; credit: string }>(
    'SELECT status, plan_id AS plan, credit_micros::text AS credit FROM billing.accounts WHERE account_id = $1',
    [h.world.account('Juniper').id],
  );
  return rows[0] ?? { status: 'missing', plan: null, credit: '0' };
}

describe('Plans and credit, built only by the billing definers (billing 0008)', () => {
  it(
    "regression: a change to a dearer Plan takes a proration invoice issued from a cheaper move: pay studio to agency (80 USD), drop to free (19 USD credit), and go up to agency on that invoice instead of the 199 USD it costs",
    async () => {
      const juniper = h.world.account('Juniper').id;
      const owner = h.as('Owner of Juniper', { subAccount: null }).driver('rest');
      await h.pools.admin.query('UPDATE billing.accounts SET trial_used = true WHERE account_id = $1', [juniper]);
      ok(await owner.call('billing.subscription.start', { planId: 'studio', paymentMethodToken: 'fake_pm_visa_4242' }), 'Juniper starts the studio Plan, paid');
      const tenant = await h.tenant('Owner of Juniper', null);
      const issued = await inTenant<{ id: string; subtotal_micros: string }>(tenant, `SELECT id, subtotal_micros::text FROM billing.issue_proration($1, 'agency')`, [juniper]);
      const invoice = typeof issued === 'string' ? '' : (issued[0]?.id ?? '');
      const studioToAgency = typeof issued === 'string' ? issued : (issued[0]?.subtotal_micros ?? 'none');
      ok(await owner.call('billing.invoices.pay', { id: invoice }), 'paying the studio-to-agency invoice');
      await inTenant(tenant, `SELECT billing.change_plan($1, 'free', NULL)`, [juniper]);
      const up = await inTenant(tenant, `SELECT billing.change_plan($1, 'agency', $2)`, [juniper, invoice]);
      expect({ studioToAgency, 'going up on that invoice': typeof up === 'string' ? 'refused' : 'ok', now: await juniperBilling() }).toEqual({
        studioToAgency: '80000000',
        'going up on that invoice': 'refused',
        now: { status: 'active', plan: 'free', credit: '19000000' },
      });
    },
  );
});

describe('a Plan not on offer, only with its code (billing 0014)', () => {
  it('regression: billing.change_plan moves an Account to the code-gated free Plan without its code', async () => {
    const juniper = h.world.account('Juniper').id;
    const reset = () =>
      h.pools.admin.query("UPDATE billing.accounts SET status = 'none', plan_id = NULL, started_at = NULL, trial_started_at = NULL, trial_ends_at = NULL, trial_used = false, allowance = 0 WHERE account_id = $1", [juniper]);
    await reset();
    try {
      const owner = h.as('Owner of Juniper', { subAccount: null }).driver('rest');
      ok(await owner.call('billing.subscription.start', { planId: 'studio', paymentMethodToken: 'fake_pm_visa_4242' }), 'Juniper on the studio Plan');
      const viaTool = await owner.call('billing.plan.change', { planId: 'invited' });
      const sql = await inTenant(await h.tenant('Owner of Juniper', null), "SELECT billing.change_plan($1, 'invited', NULL)", [juniper]);
      expect({ viaTool: say(viaTool), sqlRefused: typeof sql === 'string', plan: (await juniperBilling()).plan }).toEqual({ viaTool: 'invalid_input', sqlRefused: true, plan: 'studio' });
    } finally {
      await reset();
    }
  });
});

describe('approvals, a paused Sub-account, Products as Records and password reset links', () => {
  it("lets no one approve what their own Role does not allow: Kim may not approve the Owner's assistant making a key", async () => {
    const assistant = h.assistant(OWNER, { subAccount: 'Acme' }).driver('mcp');
    const asked = await assistant.call('keys.create', { name: `asked ${newId().slice(-6)}`, kind: 'scoped', rights: { contacts: ['view'] } });
    expect(say(asked), 'the assistant asks').toBe('approval_required');
    const approvalId = asked.ok ? '' : (asked.error.approval?.id ?? '');
    expect(say(await rest(h, 'Kim').call('approvals.decide', { id: approvalId, decision: 'approve' })), 'Kim deciding').not.toBe('ok');
    expect(say(await assistant.call('keys.create', { name: 'asked again', kind: 'scoped', rights: { contacts: ['view'] } }, { approvalId })), 'the assistant trying again').not.toBe('ok');
  });

  it("keeps a paused Sub-account to its Account's staff and signed provider events: its own staff and a key are refused, an inbound text lands", async () => {
    const number = await connectNumber(h, 'Cedar');
    const key = ok<{ key: { id: string }; secret: string }>(await rest(h, OWNER, null).call('keys.create', { name: `paused ${newId().slice(-6)}`, kind: 'master' }), 'an Account-level key');
    ok(await rest(h, OWNER, null).call('clients.pause', { id: h.world.subAccount('Cedar').id }), 'Harbor pauses Cedar');
    try {
      expect({
        "Cedar's Admin": say(await rest(h, 'Cedar Admin', 'Cedar').call('contacts.list', {})),
        "Cedar's User": say(await rest(h, 'Cedar User', 'Cedar').call('contacts.list', {})),
        'a key': say(await h.app({ id: key.key.id, secret: key.secret }, { subAccount: 'Cedar' }).driver('rest').call('contacts.list', {})),
        "Harbor's Owner (Account staff)": say(await rest(h, OWNER, 'Cedar').call('contacts.list', {})),
      }).toEqual({ "Cedar's Admin": 'forbidden', "Cedar's User": 'forbidden', 'a key': 'forbidden', "Harbor's Owner (Account staff)": 'ok' });
      const body = `while paused ${newId().slice(-6)}`;
      expect(await textIn(h, '+13125550177', number.number, body), 'a text to Cedar').toBe(200);
      const { rows } = await h.pools.admin.query('SELECT 1 FROM messages WHERE sub_account_id = $1 AND body = $2', [h.world.subAccount('Cedar').id, body]);
      expect(rows.length, 'it lands').toBe(1);
    } finally {
      ok(await rest(h, OWNER, null).call('clients.resume', { id: h.world.subAccount('Cedar').id }), 'Harbor resumes Cedar');
    }
  });

  it("keeps a Product, now a Record, to its Sub-account and out of the list once in the trash", async () => {
    const made = ok<{ id: string }>(
      await rest(h, OWNER, 'Acme').call('payments.products.create', { name: `Widget ${newId().slice(-6)}`, prices: [{ amount: { amountMicros: 5_000_000, currency: 'USD' } }] }),
      "a Product of Acme's",
    );
    const { rows } = await h.pools.admin.query<{ kind: string }>('SELECT kind FROM records WHERE id = $1', [made.id]);
    expect(rows[0]?.kind, 'a Record').toBe('product');
    expect(say(await rest(h, 'Birch Admin', 'Birch').call('payments.products.get', { id: made.id })), "Birch's Admin reading it").toBe('not_found');
    const birchList = ok<{ products: { id: string }[] }>(await rest(h, 'Birch Admin', 'Birch').call('payments.products.list', {}), "Birch's Products");
    expect(birchList.products.map((p) => p.id)).not.toContain(made.id);
    ok(await rest(h, OWNER, 'Acme').call('payments.products.delete', { id: made.id }), 'to the trash');
    const acmeList = ok<{ products: { id: string }[] }>(await rest(h, OWNER, 'Acme').call('payments.products.list', {}), "Acme's Products");
    expect(acmeList.products.map((p) => p.id), 'the list').not.toContain(made.id);
  });

  it("opens a password reset link only on the Brand's host it was asked for on", async () => {
    const mark = h.fakes.email.sent.length;
    const visitor = h.anonymous('Harbor Digital').driver('rest');
    ok(await visitor.call('auth.password-reset.request', { email: 'sam@harbor.example' }), 'Sam asks for a reset on Harbor Digital');
    await h.clock.advance(2_000);
    const mail = h.fakes.email.sent.slice(mark).find((m) => JSON.stringify(m).includes('password-reset/open?token='));
    const token = /password-reset\/open\?token=([A-Za-z0-9._~%-]+)/.exec(JSON.stringify(mail ?? ''))?.[1] ?? '';
    expect(token, 'the email holds a link').not.toBe('');
    expect(say(await visitor.call('auth.password-reset.open', { token })), 'on Harbor Digital').toBe('ok');
    expect(say(await h.anonymous('Juniper').driver('rest').call('auth.password-reset.open', { token })), "on Juniper's host").toBe('not_found');
  });
});
