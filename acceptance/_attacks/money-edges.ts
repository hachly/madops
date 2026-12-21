// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { operationToken } from '../../packages/platform/tools/runtime/operations.ts';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Outcome } from '../../tests/src/drivers.ts';
import { A, brandId, connectAccountPayments, harborPay, kestrelOwner, owner, plan, withRoom } from '../_support/account.ts';
import { OWNER, deliver, usd } from '../_support/money.ts';
import { done } from '../_support/steps.ts';

const MIN = 60_000;

const said = (o: Outcome): string => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message}`);

const running = (h: Harness, id: string) => [...h.fakes.payments.subscriptions.values()].filter((s) => s.reference.id === id).at(-1);

const atProvider = (h: Harness, id: string): string => {
  const s = running(h, id);
  return s === undefined ? 'none' : (s.ended ?? 'runs');
};

async function settled(h: Harness): Promise<void> {
  for (let i = 0; i < 3; i++) await h.engine?.settle();
}

async function newClient(h: Harness, expect: Expect, name: string): Promise<string> {
  return (await done(expect, owner(h), A.ClientsCreate, { name: `${name} ${randomUUID().slice(0, 6)}`, brandId: brandId(h), timeZone: 'Europe/London' }, 'a new client of Harbor')).id;
}

async function paidPlan(h: Harness, expect: Expect, name: string): Promise<{ client: string; subscriptionId: string; paymentAccountId: string; chargeId: string }> {
  const tag = randomUUID().slice(0, 6);
  const p = await plan(h, expect, `${name} ${tag}`, { price: usd(30) });
  const client = await newClient(h, expect, name);
  const { subscription } = await done(expect, owner(h), A.PlanAssign, { subAccountId: client, clientPlanId: p.id }, 'assigning the plan');
  const charge = await h.fakes.payments.charge({ amountMicros: 30_000_000, currency: 'USD', customer: client, description: 'the first period', idempotencyKey: `plan-${tag}` });
  const paid = await deliver(h, subscription.paymentAccountId, { type: 'payment.succeeded', data: { paymentId: charge.id, subscriptionId: subscription.id, amountMicros: 30_000_000, currency: 'USD' } });
  expect.ok(paid.ok, `the provider reports its first period paid: ${said(paid)}`);
  const now = (await done(expect, owner(h), A.SeatsGet, { subAccountId: client }, 'its plan')).subscription;
  expect.ok(now?.status === 'active', `the plan is active once paid: ${JSON.stringify(now)}`);
  return { client, subscriptionId: subscription.id, paymentAccountId: subscription.paymentAccountId, chargeId: charge.id };
}

const checks: AttackChecks = {
  "a client top-up whose answer was lost, refunded in the provider's dashboard before it is recovered": async ({ h, expect }) => {
    const paymentAccountId = await harborPay(h, expect);
    const client = await newClient(h, expect, 'Lost answer');
    expect.ok((await owner(h).call('rebilling.set', { target: { subAccountId: client }, item: 'texts', rebill: true, markupBps: 20_000, currency: 'USD' })).ok, 'Harbor rebills it');
    const card = await owner(h).call('wallet.billing-card.set', { subAccountId: client, token: 'tok_fake_visa' });
    expect.ok(card.ok, `saving the client's card: ${said(card)}`);
    const balance = async (): Promise<number> => {
      const { rows } = await h.pools.admin.query<{ available: string }>("SELECT available::text FROM wallet.balance_row WHERE kind = 'sub_wallet' AND sub_account_id = $1", [client]);
      return Number(rows[0]?.available ?? '0');
    };
    const state = async (opKey: string): Promise<string> => {
      const { rows } = await h.pools.admin.query<{ state: string }>('SELECT state FROM wallet.topup WHERE op_key = $1', [opKey]);
      return rows[0]?.state ?? 'none';
    };
    const start = await balance();
    const operationId = randomUUID();
    const tenant = await h.tenant(OWNER, null);
    const opKey = `client-topup:${tenant.accountId}:${client}:${operationToken(tenant, operationId)}`;
    h.fakes.payments.behaveNext('timeout-until-settled');
    const asked = await owner(h).call('wallet.client-topups.create', { subAccountId: client, amount: usd(20) }, { operationId });
    const charge = h.fakes.payments.sent.find((c) => c.idempotencyKey?.endsWith(opKey));
    if (charge === undefined) throw new Error(`the provider took no charge for the top-up: ${said(asked)}`);
    const lost = { asked: asked.ok ? 'ok' : 'refused', state: await state(opKey), held: (await balance()) - start };
    expect.equal(lost, { asked: 'refused', state: 'charging', held: 0 }, 'the top-up waits on the provider, charging and posting nothing');
    const refund = await h.fakes.payments.refund(charge.id, 8_000_000);
    const event = await deliver(h, paymentAccountId, { type: 'refund.succeeded', data: { paymentId: charge.id, refundId: refund.id, amountMicros: 8_000_000, currency: 'USD' } });
    expect.ok(event.ok, `the provider's refund event is taken: ${said(event)}`);
    await settled(h);
    h.fakes.payments.settleUnknown();
    await h.clock.advance(2 * MIN);
    await settled(h);
    return {
      state: await state(opKey),
      held: (await balance()) - start,
      refundedAtProvider: h.fakes.payments.refunds.filter((r) => r.chargeId === charge.id).map((r) => r.amountMicros),
    };
  },

  "a Client plan's subscription at the provider after its Sub-account is handed over": async ({ h, expect }) => {
    const { client, subscriptionId, paymentAccountId } = await paidPlan(h, expect, 'Handed over');
    const before = atProvider(h, subscriptionId);
    expect.equal(before, 'runs', 'the provider runs the paid plan before the handover');
    const offer = await done(expect, owner(h), A.HandoverStart, { subAccountId: client, toAccountId: h.world.account('Kestrel').id }, 'Harbor offers the client to Kestrel');
    await withRoom(h, 'Kestrel', () => done(expect, kestrelOwner(h), A.HandoverAccept, { id: offer.id }, 'Kestrel accepts it'));
    await settled(h);
    const { rows } = await h.pools.admin.query<{ account_id: string }>('SELECT account_id FROM sub_accounts WHERE id = $1', [client]);
    expect.equal(rows[0]?.account_id, h.world.account('Kestrel').id, 'the client moved to Kestrel');
    const afterHandover = atProvider(h, subscriptionId);
    const renewal = await h.fakes.payments.charge({ amountMicros: 30_000_000, currency: 'USD', customer: client, description: 'a renewal', idempotencyKey: `renewal-${randomUUID()}` });
    const reported = await deliver(h, paymentAccountId, { type: 'payment.succeeded', data: { paymentId: renewal.id, subscriptionId, amountMicros: 30_000_000, currency: 'USD' } });
    await settled(h);
    return {
      afterHandover,
      renewal: [said(reported), h.fakes.payments.refunds.filter((r) => r.chargeId === renewal.id).map((r) => r.amountMicros)],
    };
  },

  "a refund of a Client plan's payment through the Payment account its subscription moved off": async ({ h, expect }) => {
    const { client, subscriptionId, paymentAccountId, chargeId } = await paidPlan(h, expect, 'Moved off');
    const second = (await connectAccountPayments(h, expect)).id;
    await done(expect, owner(h), A.SubscriptionsMove, { subscriptionIds: [subscriptionId], paymentAccountId: second }, 'moving the subscription to the second Payment account');
    const refund = await h.fakes.payments.refund(chargeId, 10_000_000);
    const event = await deliver(h, paymentAccountId, { type: 'refund.succeeded', data: { paymentId: chargeId, refundId: refund.id, amountMicros: 10_000_000, currency: 'USD' } });
    await settled(h);
    const month = new Date(h.clock.now()).toISOString().slice(0, 7);
    const revenue = await done(expect, owner(h), A.RevenueGet, { month }, "the month's revenue");
    return {
      event: said(event),
      refunds: revenue.refunds.filter((r) => r.subAccountId === client).map((r) => r.amount.amountMicros),
    };
  },
};

export default checks;
