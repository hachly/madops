// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import { A, B, brandId, connectAccountPayments, harborPay, lastAction, owner, plan, subId } from '../_support/account.ts';
import { ACME_ADMIN, BIRCH_ADMIN, CEDAR_ADMIN, HARBOR_DIGITAL, accountScope, deliver, lacking, usd } from '../_support/money.ts';
import { done, entries, poll, rest, withRole } from '../_support/steps.ts';
import type { Out } from '../contracts/shared.ts';

type Subscription = NonNullable<Out<typeof A.SeatsGet>['subscription']>;
type Resold = NonNullable<Out<typeof A.ResaleProductsList>['products'][number]['subscription']>;

const MIN = 60_000;
const DAY = 24 * 60 * MIN;

const running = (h: Harness, id: string) => [...h.fakes.payments.subscriptions.values()].filter((s) => s.reference.id === id).at(-1);

const atProvider = (h: Harness, id: string): string => {
  const s = running(h, id);
  return s === undefined ? 'none' : (s.ended ?? 'runs');
};

const said = (o: Outcome): string => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message}`);

const REFUSED = 'invalid_input with the reason';
const refusedSaying = (o: Outcome, words: readonly string[]): string =>
  !o.ok && o.error.code === 'invalid_input' && words.every((w) => o.error.message.toLowerCase().includes(w)) ? REFUSED : said(o);

async function entryOf(h: Harness, action: string, id: string): Promise<string> {
  const found = (await entries(h, id)).filter((e) => e.action === action).at(-1);
  if (!found) throw new Error(`no ${action} entry about ${id}`);
  return found.id;
}

const undo = async (h: Harness, d: Driver, action: string, id: string): Promise<Outcome> => d.call('activity-log.undo', { entryId: await entryOf(h, action, id) });

async function pastIt(h: Harness, at: string | null | undefined): Promise<void> {
  const when = Date.parse(at ?? '');
  if (!Number.isFinite(when)) throw new Error(`no time to move past: ${String(at)}`);
  await h.clock.advance(Math.max(0, when - h.clock.now()) + MIN);
}

const subscriptionOf = async (h: Harness, expect: Expect, client: string): Promise<Subscription | null> =>
  (await done(expect, owner(h), A.SeatsGet, { subAccountId: client }, 'its subscription')).subscription;

async function onPlan(h: Harness, expect: Expect, name: string, pay: boolean, existing?: string): Promise<{ client: string; sub: Subscription }> {
  const tag = randomUUID().slice(0, 6);
  const p = await plan(h, expect, `${name} ${tag}`, { price: usd(30) });
  const client = existing ?? (await done(expect, owner(h), A.ClientsCreate, { name: `${name} ${tag}`, brandId: brandId(h), timeZone: 'America/New_York' }, 'a new client')).id;
  const was = await subscriptionOf(h, expect, client);
  if (was && was.status !== 'ended' && was.status !== 'cancelling') await done(expect, owner(h), A.PlanCancel, { subAccountId: client }, 'ending the plan it is on');
  const assigned = await done(expect, owner(h), A.PlanAssign, { subAccountId: client, clientPlanId: p.id }, 'assigning the plan');
  if (!pay) return { client, sub: assigned.subscription };
  const paid = await deliver(h, assigned.subscription.paymentAccountId, {
    type: 'payment.succeeded',
    data: { paymentId: `pay_${randomUUID()}`, subscriptionId: assigned.subscription.id, amountMicros: 30_000_000, currency: 'USD' },
  });
  expect.ok(paid.ok, `the provider reports its first period paid: ${said(paid)}`);
  const sub = await subscriptionOf(h, expect, client);
  expect.ok(sub?.status === 'active' && sub.currentPeriodEnd !== null, `the plan is active once paid: ${JSON.stringify(sub)}`);
  return { client, sub: sub as Subscription };
}

const PLAN_ENDED = ['ended', 'assign the plan again'] as const;

async function priced(h: Harness, expect: Expect, productKey: string, units: number): Promise<void> {
  await harborPay(h, expect);
  const now = (await done(expect, owner(h), A.ResaleProductsList, {}, 'the products on offer')).products.find((p) => p.key === productKey)?.prices.find((p) => p.brandId === brandId(h));
  if (now?.price.amountMicros === units * 1_000_000) return;
  await done(expect, owner(h), A.ResalePriceSet, { productKey, brandId: brandId(h), price: usd(units), interval: 'month' }, `reselling ${productKey} at ${units} a month`);
}

const resold = async (expect: Expect, d: Driver, productKey: string): Promise<Resold | null> =>
  (await done(expect, d, A.ResaleProductsList, {}, 'its products')).products.find((p) => p.key === productKey)?.subscription ?? null;

async function bought(h: Harness, expect: Expect, d: Driver, productKey: string, units: number): Promise<Out<typeof A.ResaleSubscribe>> {
  const sub = await done(expect, d, A.ResaleSubscribe, { productKey }, `buying ${productKey}`);
  const paid = await deliver(h, await harborPay(h, expect), {
    type: 'payment.succeeded',
    data: { paymentId: `pay_${randomUUID()}`, checkoutId: sub.checkoutId, amountMicros: units * 1_000_000, currency: 'USD' },
  });
  expect.ok(paid.ok, `the provider reports it paid: ${said(paid)}`);
  expect.equal((await resold(expect, d, productKey))?.status, 'active', `${productKey} is on once paid`);
  return sub;
}

const checks: AttackChecks = {
  'a Role that may cancel a Client plan but not view Payments undoes its own cancel': async ({ h, expect }) => {
    const { client, sub } = await onPlan(h, expect, 'Undo rights', true, subId(h, 'Acme'));
    return withRole(h, 'Sam', lacking('payments', 'view'), async () => {
      const sam = accountScope(h, 'Sam');
      const cancelled = await sam.call(A.PlanCancel.name, { subAccountId: client });
      if (!cancelled.ok) return { cancelled: said(cancelled) };
      const ending = atProvider(h, sub.id);
      const undone = await undo(h, sam, 'client-plans.cancel', sub.id);
      const after = await subscriptionOf(h, expect, client);
      return { cancelled: said(cancelled), ending, undone: said(undone), after: [after?.status, after?.cancelAt], provider: atProvider(h, sub.id) };
    });
  },

  'a resold product stays on the Payment account that took it once its Brand sells through another': async ({ h, expect }) => {
    await priced(h, expect, 'reputation-ai', 49);
    const first = await harborPay(h, expect);
    const cedar = rest(h, CEDAR_ADMIN, 'Cedar');
    const sub = await bought(h, expect, cedar, 'reputation-ai', 49);
    const second = (await connectAccountPayments(h, expect)).id;
    await done(expect, owner(h), B.PaymentAccountSet, { brandId: brandId(h), paymentAccountId: second }, "'Harbor Digital' sells through a second Payment account");
    try {
      const fromSecond = await deliver(h, second, {
        type: 'payment.failed',
        data: { paymentId: `pay_${randomUUID()}`, subscriptionId: sub.id, amountMicros: 49_000_000, currency: 'USD', reason: 'card_declined' },
      });
      const afterSecond = (await resold(expect, cedar, 'reputation-ai'))?.status;
      await done(expect, owner(h), A.ResalePriceSet, { productKey: 'reputation-ai', brandId: brandId(h), price: usd(59), interval: 'month' }, 'a new price, 59');
      const repriced = running(h, sub.checkoutId);
      const priceAtProvider = [repriced?.price.amountMicros, repriced?.changed];
      const renewed = await deliver(h, first, { type: 'payment.succeeded', data: { paymentId: `pay_${randomUUID()}`, subscriptionId: sub.id, amountMicros: 59_000_000, currency: 'USD' } });
      const afterRenewal = await resold(expect, cedar, 'reputation-ai');
      const cancelled = await done(expect, cedar, A.ResaleCancel, { id: sub.id }, 'Cedar cancels it');
      return {
        fromSecond: [said(fromSecond), afterSecond],
        priceAtProvider,
        renewal: [said(renewed), afterRenewal?.status, afterRenewal?.price.amountMicros, afterRenewal?.nextPrice ?? null],
        cancel: [cancelled.status, atProvider(h, sub.checkoutId)],
      };
    } finally {
      await done(expect, owner(h), B.PaymentAccountSet, { brandId: brandId(h), paymentAccountId: first }, "'Harbor Digital' sells through its first Payment account again");
    }
  },

  "undoing a resold product's new price sets its subscriptions' next price back, at the provider too": async ({ h, expect }) => {
    await priced(h, expect, 'workflow-ai', 19);
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    const sub = await bought(h, expect, birch, 'workflow-ai', 19);
    await done(expect, owner(h), A.ResalePriceSet, { productKey: 'workflow-ai', brandId: brandId(h), price: usd(29), interval: 'month' }, 'a new price, 29');
    const raised = [(await resold(expect, birch, 'workflow-ai'))?.nextPrice?.amountMicros, running(h, sub.checkoutId)?.price.amountMicros];
    const undone = await owner(h).call('activity-log.undo', { entryId: (await lastAction(h, 'reselling.price.set')).id });
    const offered = (await done(expect, owner(h), A.ResaleProductsList, {}, 'the products on offer')).products.find((p) => p.key === 'workflow-ai')?.prices.find((p) => p.brandId === brandId(h));
    const after = await resold(expect, birch, 'workflow-ai');
    return {
      raised,
      undone: said(undone),
      price: offered?.price.amountMicros,
      birch: [after?.price.amountMicros, after?.nextPrice ?? null],
      provider: running(h, sub.checkoutId)?.price.amountMicros,
    };
  },

  "an unpaid Client plan's cancel, which ends it at once, cannot be undone": async ({ h, expect }) => {
    const { client, sub } = await onPlan(h, expect, 'Undo unpaid', false);
    const cancelled = await done(expect, owner(h), A.PlanCancel, { subAccountId: client }, 'cancelling it before it is paid');
    const ending = atProvider(h, sub.id);
    const undone = await undo(h, owner(h), 'client-plans.cancel', sub.id);
    const after = await subscriptionOf(h, expect, client);
    return { cancelled: cancelled.status, ending, undone: refusedSaying(undone, PLAN_ENDED), after: after?.status ?? 'no plan', provider: atProvider(h, sub.id) };
  },

  "a Client plan's cancel at its period's end, undone before that end, runs on at the provider and renews": async ({ h, expect }) => {
    const { client, sub } = await onPlan(h, expect, 'Undo before', true);
    const cancelled = await done(expect, owner(h), A.PlanCancel, { subAccountId: client }, "cancelling at the period's end");
    const ending = atProvider(h, sub.id);
    const undone = await undo(h, owner(h), 'client-plans.cancel', sub.id);
    const back = await subscriptionOf(h, expect, client);
    const provider = atProvider(h, sub.id);
    await pastIt(h, sub.currentPeriodEnd);
    const next = new Date(Date.parse(sub.currentPeriodEnd ?? '') + 30 * DAY).toISOString();
    const renewed = await deliver(h, sub.paymentAccountId, {
      type: 'payment.succeeded',
      data: { paymentId: `pay_${randomUUID()}`, subscriptionId: sub.id, amountMicros: 30_000_000, currency: 'USD', periodEnd: next },
    });
    const after = await subscriptionOf(h, expect, client);
    return {
      cancelled: [cancelled.status, cancelled.cancelAt === sub.currentPeriodEnd],
      ending,
      undone: said(undone),
      back: [back?.status, back?.cancelAt],
      provider,
      renewed: [said(renewed), after?.status, Date.parse(after?.currentPeriodEnd ?? '') === Date.parse(next)],
    };
  },

  "a Client plan's cancel undone after its period ended is refused with the reason and changes nothing": async ({ h, expect }) => {
    const { client, sub } = await onPlan(h, expect, 'Undo late', true);
    const cancelled = await done(expect, owner(h), A.PlanCancel, { subAccountId: client }, "cancelling at the period's end");
    await pastIt(h, cancelled.cancelAt);
    const late = await undo(h, owner(h), 'client-plans.cancel', sub.id);
    const afterLate = await subscriptionOf(h, expect, client);
    const stopped = await deliver(h, sub.paymentAccountId, { type: 'subscription.updated', data: { subscriptionId: sub.id, status: 'canceled' } });
    expect.ok(stopped.ok, `the provider reports it ended: ${said(stopped)}`);
    const ended = await undo(h, owner(h), 'client-plans.cancel', sub.id);
    const afterEnded = await subscriptionOf(h, expect, client);
    return {
      late: [refusedSaying(late, PLAN_ENDED), afterLate?.status, afterLate?.cancelAt === cancelled.cancelAt],
      ended: [refusedSaying(ended, PLAN_ENDED), afterEnded?.status ?? 'no plan'],
      provider: atProvider(h, sub.id),
    };
  },

  "a resold product's cancel at its period's end, undone before that end, runs on at the provider and past that end": async ({ h, expect }) => {
    await priced(h, expect, 'reputation-ai', 29);
    const acme = rest(h, ACME_ADMIN, 'Acme');
    const sub = await bought(h, expect, acme, 'reputation-ai', 29);
    const cancelled = await done(expect, acme, A.ResaleCancel, { id: sub.id }, "cancelling at the period's end");
    const ending = atProvider(h, sub.checkoutId);
    const undone = await undo(h, acme, 'reselling.cancel', sub.id);
    const back = await resold(expect, acme, 'reputation-ai');
    const provider = atProvider(h, sub.checkoutId);
    await pastIt(h, cancelled.cancelAt);
    const past = (await resold(expect, acme, 'reputation-ai'))?.status;
    const renewed = await deliver(h, await harborPay(h, expect), { type: 'payment.succeeded', data: { paymentId: `pay_${randomUUID()}`, subscriptionId: sub.id, amountMicros: 29_000_000, currency: 'USD' } });
    const after = await resold(expect, acme, 'reputation-ai');
    return {
      cancelled: [cancelled.status, cancelled.cancelAt !== null],
      ending,
      undone: said(undone),
      back: [back?.status, back?.cancelAt],
      provider,
      past,
      renewed: [said(renewed), after?.status],
    };
  },

  "a resold product that ended at its cancel's end: undoing the cancel is a conflict that says so": async ({ h, expect }) => {
    await priced(h, expect, 'reputation-ai', 29);
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    const sub = await bought(h, expect, birch, 'reputation-ai', 29);
    const cancelled = await done(expect, birch, A.ResaleCancel, { id: sub.id }, "cancelling at the period's end");
    await pastIt(h, cancelled.cancelAt);
    const ended = (await resold(expect, birch, 'reputation-ai'))?.status;
    const undone = await undo(h, birch, 'reselling.cancel', sub.id);
    return { ended, undone: refusedSaying(undone, ['ended']), after: (await resold(expect, birch, 'reputation-ai'))?.status, provider: atProvider(h, sub.checkoutId) };
  },

  "a paid sign-up to a per-seat plan has its first period's seats counted before its renewal": async ({ h, expect }) => {
    const tag = randomUUID().slice(0, 6);
    const p = await plan(h, expect, `Seats signup ${tag}`, { price: usd(20), perSeat: true, seats: 3 });
    const businessName = `Seat Co ${tag}`;
    const checkout = await done(expect, h.anonymous(HARBOR_DIGITAL).driver('rest'), A.PlanCheckout, { clientPlanId: p.id, businessName, email: `owner-${tag}@example.com` }, 'a visitor signs up');
    const paid = await deliver(h, checkout.paymentAccountId, {
      type: 'payment.succeeded',
      data: { paymentId: `pay_${checkout.checkoutId}`, checkoutId: checkout.checkoutId, amountMicros: checkout.amountDue.amountMicros, currency: checkout.amountDue.currency },
    });
    expect.ok(paid.ok, `the provider reports the sign-up paid: ${said(paid)}`);
    const made = await poll(
      async () => (await done(expect, owner(h), A.ClientsList, { q: businessName }, 'the client list')).clients.find((c) => c.name === businessName) ?? null,
      'its Sub-account',
      30_000,
    );
    const first = await done(expect, owner(h), A.SeatsGet, { subAccountId: made.id }, 'its plan');
    const seats = first.subscription?.seats ?? null;
    const opened = running(h, checkout.checkoutId)?.quantity;
    const end = Date.parse(first.subscription?.currentPeriodEnd ?? '');
    expect.ok(Number.isFinite(end), `its first period has an end: ${JSON.stringify(first.subscription)}`);
    await h.clock.advance(Math.max(0, end - h.clock.now() - 30 * MIN));
    const counted = await done(expect, owner(h), A.SeatsGet, { subAccountId: made.id }, 'its plan before the renewal');
    const atRenewal = running(h, checkout.checkoutId);
    return {
      first: [first.subscription?.status, seats !== null && seats > 1, opened === seats],
      counted: [counted.seatsAtRenewal, atRenewal?.quantity, atRenewal?.changed ?? null],
    };
  },

  "a sign-up's subscription moved to another plan and cancelled: the provider's price follows, it stops, and a charge after its end goes back": async ({ h, expect }) => {
    const tag = randomUUID().slice(0, 6);
    const a = await plan(h, expect, `Signup A ${tag}`, { price: usd(30) });
    const b = await plan(h, expect, `Signup B ${tag}`, { price: usd(50) });
    const businessName = `Moved Co ${tag}`;
    const checkout = await done(expect, h.anonymous(HARBOR_DIGITAL).driver('rest'), A.PlanCheckout, { clientPlanId: a.id, businessName, email: `owner-${tag}@example.com` }, 'a visitor signs up to plan A');
    const first = await h.fakes.payments.charge({ amountMicros: checkout.amountDue.amountMicros, currency: checkout.amountDue.currency, customer: `owner-${tag}@example.com`, description: 'the first period', idempotencyKey: `signup-${tag}` });
    const paid = await deliver(h, checkout.paymentAccountId, {
      type: 'payment.succeeded',
      data: { paymentId: first.id, checkoutId: checkout.checkoutId, amountMicros: checkout.amountDue.amountMicros, currency: checkout.amountDue.currency },
    });
    expect.ok(paid.ok, `the provider reports the sign-up paid: ${said(paid)}`);
    const made = await poll(
      async () => (await done(expect, owner(h), A.ClientsList, { q: businessName }, 'the client list')).clients.find((c) => c.name === businessName) ?? null,
      'its Sub-account',
      30_000,
    );
    await done(expect, owner(h), A.PlanChange, { subAccountId: made.id, clientPlanId: b.id }, 'the Owner moving it to plan B');
    const priceAfterMove = running(h, checkout.checkoutId)?.price.amountMicros ?? null;
    await done(expect, owner(h), A.PlanCancel, { subAccountId: made.id }, 'the Owner cancelling it');
    const afterCancel = running(h, checkout.checkoutId)?.ended ?? 'runs on';
    const end = (await subscriptionOf(h, expect, made.id))?.currentPeriodEnd;
    await pastIt(h, end);
    const stopped = await deliver(h, checkout.paymentAccountId, { type: 'subscription.updated', data: { checkoutId: checkout.checkoutId, status: 'canceled' } });
    expect.ok(stopped.ok, `the provider's report is taken: ${said(stopped)}`);
    const ended = await subscriptionOf(h, expect, made.id);
    const late = await h.fakes.payments.charge({ amountMicros: 50_000_000, currency: 'USD', customer: `owner-${tag}@example.com`, description: 'a renewal', idempotencyKey: `renewal-${tag}` });
    const renewal = await deliver(h, checkout.paymentAccountId, { type: 'payment.succeeded', data: { paymentId: late.id, checkoutId: checkout.checkoutId, amountMicros: 50_000_000, currency: 'USD' } });
    return {
      priceAfterMove,
      afterCancel,
      planAfterItsEnd: ended?.status ?? 'no plan',
      lateCharge: [said(renewal), h.fakes.payments.refunds.filter((r) => r.chargeId === late.id).map((r) => r.amountMicros)],
    };
  },
};

export default checks;
