// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { operationToken } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Outcome } from '../src/drivers.ts';
import type { Harness } from '../src/index.ts';
import { ACME_MAIN, ADMIN, MINUTE, bootBulk, readyToText } from './attack-bulk-send.ts';
import { CARD, OWNER, code, deliver, ok, paidInvoice, said, topUp, usd } from './attack-payments.ts';

const JUNIPER = 'Owner of Juniper';
const HOUR = 60 * MINUTE;

let h: Harness;
beforeAll(async () => {
  h = await bootBulk();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const at = (who: string, subAccount: string | null): Driver => h.as(who, { subAccount }).driver('rest');
const harbor = (): Driver => at(OWNER, null);

async function settled(): Promise<void> {
  for (let i = 0; i < 3; i++) await h.engine?.settle();
}

async function sellThrough(provider: 'fake' | 'fake-b'): Promise<string> {
  const { account } = ok<{ account: { id: string } }>(await harbor().call('payments.accounts.connect', { provider }), `connecting a Payment account on ${provider}`);
  ok(await deliver(h, account.id, { type: 'account.updated', data: { requirements: [], ready: true, lossesCarriedBy: 'provider' } }, provider), 'the account ready');
  ok(await harbor().call('brands.payment-account.set', { brandId: h.world.brand('Harbor Digital').id, paymentAccountId: account.id }), 'Harbor Digital sells through it');
  return account.id;
}

async function rebilledClient(): Promise<string> {
  const client = ok<{ id: string }>(await harbor().call('clients.create', { name: `Review ${randomUUID().slice(0, 6)}`, timeZone: 'Europe/London' }), 'a new client of Harbor').id;
  ok(await harbor().call('rebilling.set', { target: { subAccountId: client }, item: 'texts', rebill: true, markupBps: 20_000, currency: 'USD' }), 'Harbor rebills it');
  return client;
}

async function subWallet(subAccountId: string): Promise<number> {
  const { rows } = await h.pools.admin.query<{ available: string }>("SELECT available::text FROM wallet.balance_row WHERE kind = 'sub_wallet' AND sub_account_id = $1", [subAccountId]);
  return Number(rows[0]?.available ?? '0');
}

async function spendable(): Promise<bigint> {
  const { rows } = await h.pools.admin.query<{ t: string }>(
    "SELECT coalesce(sum(available), 0)::text AS t FROM wallet.balance_row WHERE account_id = $1 AND kind <> 'sub_wallet'",
    [h.world.account('Harbor').id],
  );
  return BigInt(rows[0]?.t ?? '0');
}

function draft(output: number): Promise<Outcome> {
  h.fakes.ai.script([{ text: 'A draft.', usage: { input: 1, output } }]);
  return at('Sam', 'Acme').call('ai.text.draft', { action: 'draft', brief: `A welcome text ${randomUUID().slice(0, 8)}.` });
}

async function nearEmpty(): Promise<void> {
  for (let i = 0; i < 40; i++) {
    await settled();
    const left = await spendable();
    if (left < 1_000_000n) return;
    ok(await draft(Math.max(Number(((left - 500_000n) * 1_000n) / 3_750n), 1)), 'spending the Wallet down');
  }
  throw new Error(`Harbor's Wallet would not go under a dollar: ${await spendable()}`);
}

async function phoneContact(name: string): Promise<string> {
  const phone = `+1415${String(5_000_000 + Math.floor(Math.random() * 4_999_999))}`;
  return ok<{ id: string }>(await at(OWNER, 'Acme').call('contacts.create', { firstName: name, phone }), `adding ${name}`).id;
}

describe("a queued text's Wallet hold", () => {
  it('regression: a text whose hold was released while it waited out the carrier is held for again as it leaves, and stops when the Wallet cannot cover it', async () => {
    await readyToText(h, 1_000_000);
    await nearEmpty();
    const ada = await phoneContact('Ada');
    const bob = await phoneContact('Bob');
    const tag = randomUUID().slice(0, 8);
    h.fakes.sms.throttle(ACME_MAIN, 1_000);
    const queued = await at(ADMIN, 'Acme').call('conversations.send', { contactId: ada, channel: 'sms', body: `Your order is ready ${tag}` });
    ok(queued, 'texting Ada while the carrier turns texts away');
    await settled();
    const holds = async () =>
      (
        await h.pools.admin.query<{ state: string }>(
          `SELECT r.state FROM engine.dispatch d JOIN wallet.reservation r ON r.id = d.reservation_id WHERE d.sub_account_id = $1 AND d.state = 0 ORDER BY r.created_at`,
          [h.world.subAccount('Acme').id],
        )
      ).rows.map((r) => r.state);
    const heldBefore = await holds();
    await h.clock.advance(73 * HOUR);
    let heldAfter = await holds();
    for (let i = 0; i < 60 && heldAfter.some((s) => s === 'held' || s === 'unknown'); i++) {
      await new Promise<void>((resolve) => setTimeout(resolve, 1_000));
      await settled();
      heldAfter = await holds();
    }
    const spent = said(await draft(3_000_000));
    await settled();
    const other = await at(ADMIN, 'Acme').call('conversations.send', { contactId: bob, channel: 'sms', body: `Your order is ready too ${tag}` });
    const otherStatus = other.ok ? (other.data as { status: string }).status : code(other);
    h.fakes.sms.throttle(ACME_MAIN, 0);
    await h.clock.advance(5 * MINUTE);
    await settled();
    const reached = h.fakes.sms.sent.filter((s) => s.body.includes(`Your order is ready ${tag}`)).length;
    expect(
      { heldBefore, heldAfter, spent: spent.split(' ')[0], otherStatus, reached },
      `the queued text: ${said(queued)}; the other text: ${said(other)}`,
    ).toEqual({ heldBefore: ['held'], heldAfter: ['released_unmatched'], spent: 'ok', otherStatus: 'blocked', reached: 0 });
  }, 600_000);
});

describe('top-ups whose answer was lost', () => {
  it("regression: a client top-up whose answer was lost is asked again only at the Payment account that took it, never charged at the Brand's new one", async () => {
    await sellThrough('fake');
    const client = await rebilledClient();
    ok(await harbor().call('wallet.billing-card.set', { subAccountId: client, token: CARD }), "the client's card at P1");
    const operationId = randomUUID();
    const tenant = await h.tenant(OWNER, null);
    const key = `client-topup:${tenant.accountId}:${client}:${operationToken(tenant, operationId)}`;
    try {
      h.fakes.payments.behaveNext('timeout-until-settled');
      const first = await harbor().call('wallet.client-topups.create', { subAccountId: client, amount: usd(50) }, { operationId });
      expect(code(first), `the first try: ${said(first)}`).toBe('operation_in_progress');
      await sellThrough('fake-b');
      ok(await harbor().call('wallet.billing-card.set', { subAccountId: client, token: CARD }), "the client's card at P2");
      const again = await harbor().call('wallet.client-topups.create', { subAccountId: client, amount: usd(50) }, { operationId });
      const charged = h.fakes.payments.sent.filter((c) => c.idempotencyKey?.includes(key)).map((c) => `${c.idempotencyKey?.split(':')[0]} ${c.amountMicros}`);
      expect({ charged }, `the retry: ${said(again)}`).toEqual({ charged: ['fake 50000000'] });
    } finally {
      h.fakes.payments.settleUnknown();
    }
  });

  it("regression: a top-up retried by its operation id past the provider's idempotency window charges nothing more", async () => {
    const payments = h.fakes.payments;
    const real = payments.charge.bind(payments);
    const operationId = randomUUID();
    const tenant = await h.tenant(OWNER, null);
    const key = `topup:${tenant.accountId}:${operationToken(tenant, operationId)}`;
    let first: Outcome;
    const realTaken = payments.taken.bind(payments);
    payments.charge = async (c) => {
      await real(c);
      throw new Error('socket hang up');
    };
    payments.taken = () => undefined;
    try {
      first = await topUp(h, usd(7), operationId);
    } finally {
      payments.charge = real;
      payments.taken = realTaken;
    }
    expect(code(first), `the first try: ${said(first)}`).toBe('operation_in_progress');
    const claimedAt = (await h.pools.admin.query("SELECT 1 FROM information_schema.columns WHERE table_schema = 'wallet' AND table_name = 'topup' AND column_name = 'claimed_at'")).rowCount === 1;
    const aged = await h.pools.admin.query(
      `UPDATE wallet.topup SET created_at = created_at - interval '48 hours'${claimedAt ? ", claimed_at = claimed_at - interval '48 hours'" : ''} WHERE op_key = $1 AND state = 'charging'`,
      [key],
    );
    expect(aged.rowCount, 'the claim left charging').toBe(1);
    payments.charge = (c) => real(c.idempotencyKey?.endsWith(key) ? { ...c, idempotencyKey: `${c.idempotencyKey}:after-window` } : c);
    let again: Outcome;
    try {
      again = await topUp(h, usd(7), operationId);
    } finally {
      payments.charge = real;
    }
    const charged = payments.sent.filter((c) => c.idempotencyKey?.includes(key)).map((c) => c.amountMicros);
    expect({ charged }, `the retry: ${said(again)}`).toEqual({ charged: [7_000_000] });
  });
});

describe("a client top-up's operation id after a handover", () => {
  it("regression: the Account a Sub-account was handed over to never gets the old Account's top-up and receipt for a reused operation id", async () => {
    const p1 = await sellThrough('fake');
    const client = await rebilledClient();
    ok(await harbor().call('wallet.billing-card.set', { subAccountId: client, token: CARD }), "the client's card");
    const operationId = randomUUID();
    const top = ok<{ topUp: { id: string; paymentId: string }; receipt: { id: string } }>(
      await harbor().call('wallet.client-topups.create', { subAccountId: client, amount: usd(20) }, { operationId }),
      "Harbor's client top-up",
    );
    ok(await deliver(h, p1, { type: 'refund.succeeded', data: { paymentId: top.topUp.paymentId, refundId: `re_dashboard_${randomUUID()}`, amountMicros: 20_000_000, currency: 'USD' } }), 'refunded in the dashboard');
    await settled();
    expect(await subWallet(client), 'the Sub-account Wallet is settled').toBe(0);
    const juniper = h.world.account('Juniper').id;
    await h.pools.admin.query("UPDATE accounts SET kind = 'agency' WHERE id = $1", [juniper]);
    const offer = ok<{ id: string }>(await harbor().call('handovers.start', { subAccountId: client, toAccountId: juniper }), 'Harbor offers the client to Juniper');
    ok(await at(JUNIPER, null).call('handovers.accept', { id: offer.id }), 'Juniper accepts');
    await settled();
    const moved = await h.pools.admin.query<{ account_id: string }>('SELECT account_id FROM sub_accounts WHERE id = $1', [client]);
    expect(moved.rows[0]?.account_id, 'the client moved to Juniper').toBe(juniper);
    const { account } = ok<{ account: { id: string } }>(await at(JUNIPER, null).call('payments.accounts.connect', { provider: 'fake' }), "connecting Juniper's Payment account");
    ok(await deliver(h, account.id, { type: 'account.updated', data: { requirements: [], ready: true, lossesCarriedBy: 'provider' } }), 'the account ready');
    ok(await at(JUNIPER, null).call('rebilling.set', { target: { subAccountId: client }, item: 'texts', rebill: true, markupBps: 20_000, currency: 'USD' }), 'Juniper rebills it');
    const again = await at(JUNIPER, null).call('wallet.client-topups.create', { subAccountId: client, amount: usd(20) }, { operationId });
    const answered = again.ok ? (again.data as { topUp: { id: string }; receipt: { id: string } }) : null;
    expect({ topUp: answered?.topUp.id ?? null, receipt: answered?.receipt.id ?? null }, `Juniper's top-up: ${said(again)}`).not.toEqual({ topUp: top.topUp.id, receipt: top.receipt.id });
  });
});

describe('a refund that never reached the provider', () => {
  it('regression: a refund whose asks never reached the provider is asked again under its key once the provider can be reached', async () => {
    const { payment } = await paidInvoice(h, { amount: usd(100) });
    const payments = h.fakes.payments;
    const real = payments.refund.bind(payments);
    let tries = 0;
    payments.refund = () => {
      tries++;
      return Promise.reject(new Error('connect ECONNREFUSED'));
    };
    const operationId = randomUUID();
    let first: Outcome;
    try {
      first = await at(OWNER, 'Acme').call('payments.refunds.create', { paymentId: payment.id }, { operationId });
    } finally {
      payments.refund = real;
    }
    const pending = first.ok ? (first.data as { refund: { status: string } }).refund.status : code(first);
    const again = await at(OWNER, 'Acme').call('payments.refunds.create', { paymentId: payment.id }, { operationId });
    await h.clock.advance(2 * HOUR);
    await settled();
    const atProvider = payments.refunds.filter((r) => r.chargeId === payment.providerPaymentId).map((r) => r.amountMicros);
    expect({ tries, pending, atProvider }, `the retry: ${said(again)}`).toEqual({ tries: 2, pending: 'pending', atProvider: [100_000_000] });
  });
});
