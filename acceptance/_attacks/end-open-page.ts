// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { Harness } from '../../tests/src/boot.ts';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import { A, brandId, connectAccountPayments, harborPay, owner, plan } from '../_support/account.ts';
import { ACME_ADMIN, deliver, usd } from '../_support/money.ts';
import { done, rest } from '../_support/steps.ts';

const running = (h: Harness, id: string) => [...h.fakes.payments.subscriptions.values()].filter((s) => s.reference.id === id);

async function taken(h: Harness, amountMicros: number): Promise<string> {
  return (await h.fakes.payments.charge({ amountMicros, currency: 'USD', customer: 'payer@example.com', description: 'a subscription period', idempotencyKey: `sub-${randomUUID()}` })).id;
}

const refundsOf = (h: Harness, chargeId: string) => h.fakes.payments.refunds.filter((r) => r.chargeId === chargeId).map((r) => r.amountMicros);
const said = (o: { ok: boolean; error?: { code: string; message: string } }) => (o.ok ? 'ok' : `${o.error?.code ?? '?'}: ${o.error?.message ?? ''}`);

const checks: AttackChecks = {
  'a Client plan cancelled before its page was paid: the late payment ends it at the provider again and is refunded in full': async ({ h, expect }) => {
    const tag = randomUUID().slice(0, 6);
    const pro = await plan(h, expect, `Late ${tag}`, { price: usd(99) });
    const client = (await done(expect, owner(h), A.ClientsCreate, { name: `Late ${tag}`, brandId: brandId(h), timeZone: 'America/New_York' }, 'a new client')).id;
    const sub = (await done(expect, owner(h), A.PlanAssign, { subAccountId: client, clientPlanId: pro.id }, 'assigning the plan')).subscription;
    await done(expect, owner(h), A.PlanCancel, { subAccountId: client }, 'cancelling it before it is paid');
    const atProvider = running(h, sub.id).at(-1);
    expect.equal(atProvider?.ended ?? null, 'now', 'the cancel ends it at the provider');
    if (atProvider) atProvider.ended = null;
    const charge = await taken(h, 99_000_000);
    const out = await deliver(h, sub.paymentAccountId, { type: 'payment.succeeded', data: { paymentId: charge, subscriptionId: sub.id, amountMicros: 99_000_000, currency: 'USD', providerSubscriptionId: `sub_fake_${tag}` } });
    expect.ok(out.ok, `the provider's report is taken: ${said(out)}`);
    expect.equal(running(h, sub.id).at(-1)?.ended ?? null, 'now', 'the late payment ends it at the provider at once');
    expect.equal(refundsOf(h, charge), [99_000_000], 'and is refunded in full');
    const after = await done(expect, owner(h), A.SeatsGet, { subAccountId: client }, 'its subscription');
    expect.equal(after.subscription?.status ?? 'no plan', 'no plan', 'the plan stays ended');
  },

  "a subscription moved before it was paid: the old account's page paid late is ended there and refunded, and the new page stands": async ({ h, expect }) => {
    const tag = randomUUID().slice(0, 6);
    const pro = await plan(h, expect, `Moved ${tag}`, { price: usd(59) });
    const client = (await done(expect, owner(h), A.ClientsCreate, { name: `Moved ${tag}`, brandId: brandId(h), timeZone: 'America/New_York' }, 'a new client')).id;
    await harborPay(h, expect);
    const sub = (await done(expect, owner(h), A.PlanAssign, { subAccountId: client, clientPlanId: pro.id }, 'assigning the plan')).subscription;
    const other = (await connectAccountPayments(h, expect)).id;
    const moved = await owner(h).call('client-plans.subscriptions.move', { subscriptionIds: [sub.id], paymentAccountId: other });
    expect.ok(moved.ok, `moving it to another Payment account: ${said(moved)}`);
    const old = running(h, sub.id).find((s) => s.ended !== null);
    const fresh = running(h, sub.id).find((s) => s.ended === null);
    expect.ok(old !== undefined && fresh !== undefined, 'the old page ended and a new one runs');
    if (old) old.ended = null;
    const charge = await taken(h, 59_000_000);
    const out = await deliver(h, sub.paymentAccountId, { type: 'payment.succeeded', data: { paymentId: charge, subscriptionId: sub.id, amountMicros: 59_000_000, currency: 'USD' } });
    expect.ok(out.ok, `the old account's report is taken: ${said(out)}`);
    expect.equal(old?.ended ?? null, 'now', 'the old page is ended there');
    expect.equal(refundsOf(h, charge), [59_000_000], 'its payment is refunded in full');
    expect.equal(fresh?.ended ?? null, null, "the new account's page stands");
    const after = await done(expect, owner(h), A.SeatsGet, { subAccountId: client }, 'its subscription');
    expect.equal([after.subscription?.paymentAccountId, after.subscription?.status], [other, 'awaiting-payment'], 'awaiting payment on the new account');
  },

  'a resold product cancelled before its page was paid: the late payment ends it at the provider again and is refunded in full': async ({ h, expect }) => {
    const account = await harborPay(h, expect);
    await done(expect, owner(h), A.ResalePriceSet, { productKey: 'reputation-ai', brandId: brandId(h), price: usd(49), interval: 'month' }, 'reselling the branded app');
    const acme = rest(h, ACME_ADMIN, 'Acme');
    const listed = (await done(expect, acme, A.ResaleProductsList, {}, "Acme's products")).products.find((p) => p.key === 'reputation-ai');
    if (listed?.subscription && listed.subscription.status !== 'ended') await acme.call('reselling.cancel', { id: listed.subscription.id });
    const bought = await done(expect, acme, A.ResaleSubscribe, { productKey: 'reputation-ai' }, 'Acme buys the branded app');
    await done(expect, acme, A.ResaleCancel, { id: bought.id }, 'Acme cancels before paying');
    const atProvider = running(h, bought.checkoutId).at(-1);
    expect.equal(atProvider?.ended ?? null, 'now', 'the cancel ends it at the provider');
    if (atProvider) atProvider.ended = null;
    const charge = await taken(h, 49_000_000);
    const out = await deliver(h, account, { type: 'payment.succeeded', data: { paymentId: charge, checkoutId: bought.checkoutId, amountMicros: 49_000_000, currency: 'USD' } });
    expect.ok(out.ok, `the provider's report is taken: ${said(out)}`);
    expect.equal(running(h, bought.checkoutId).at(-1)?.ended ?? null, 'now', 'the late payment ends it at the provider at once');
    expect.equal(refundsOf(h, charge), [49_000_000], 'and is refunded in full');
    const after = (await done(expect, acme, A.ResaleProductsList, {}, "Acme's products")).products.find((p) => p.key === 'reputation-ai');
    expect.equal(after?.subscription?.status, 'ended', 'the product stays ended');
  },

  'a payment for a plan still running is kept': async ({ h, expect }) => {
    const tag = randomUUID().slice(0, 6);
    const pro = await plan(h, expect, `Kept ${tag}`, { price: usd(19) });
    const client = (await done(expect, owner(h), A.ClientsCreate, { name: `Kept ${tag}`, brandId: brandId(h), timeZone: 'America/New_York' }, 'a new client')).id;
    const assigned = await done(expect, owner(h), A.PlanAssign, { subAccountId: client, clientPlanId: pro.id }, 'assigning the plan');
    const charge = await taken(h, 19_000_000);
    const out = await deliver(h, assigned.subscription.paymentAccountId, { type: 'payment.succeeded', data: { paymentId: charge, subscriptionId: assigned.subscription.id, amountMicros: 19_000_000, currency: 'USD' } });
    expect.ok(out.ok, `the provider's report is taken: ${said(out)}`);
    expect.equal(refundsOf(h, charge), [], 'nothing is refunded');
    const after = await done(expect, owner(h), A.SeatsGet, { subAccountId: client }, 'its subscription');
    expect.equal([after.subscription?.status, running(h, assigned.subscription.id).at(-1)?.ended ?? null], ['active', null], 'the plan is active and still runs at the provider');
  },
};

export default checks;
