// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { Harness } from '../../tests/src/boot.ts';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import { A, brandId, harborPay, owner, plan, subId } from '../_support/account.ts';
import * as PL from '../contracts/platform.ts';
import { K, slotsOn, visitor } from '../_support/calendars.ts';
import { P, oneTime, paymentAccount, product, visitor as payer } from '../_support/payments.ts';
import { ACME_ADMIN, OWNER, deliver, usd } from '../_support/money.ts';
import { done, rest } from '../_support/steps.ts';
import { ADA, paidCalendar } from '../calendars/helpers-booking.ts';

async function eventLost<T>(h: Harness, chargeId: string, fn: () => Promise<T>): Promise<T> {
  const fakes = h.fakes as { webhook: typeof h.fakes.webhook };
  const real = h.fakes.webhook;
  fakes.webhook = async (provider, build) => {
    const body = String(build('https://hooks.example/').body);
    if (body.includes(chargeId) && body.includes('payment.succeeded')) return { status: 200 };
    return real.call(h.fakes, provider, build);
  };
  try {
    return await fn();
  } finally {
    fakes.webhook = real;
  }
}

async function looked(h: Harness, minutes: number): Promise<void> {
  await h.clock.advance(minutes * MIN);
  for (let i = 0; i < 3; i++) await h.engine?.settle();
}

const running = (h: Harness, id: string) => [...h.fakes.payments.subscriptions.values()].filter((s) => s.reference.id === id);

const said = (o: { ok: boolean; error?: { code: string; message: string } }) => (o.ok ? 'ok' : `${o.error?.code ?? '?'}: ${o.error?.message ?? ''}`);

const MIN = 60_000;

const checks: AttackChecks = {
  "a resold product's new price reaches the provider from each running subscription's renewal": async ({ h, expect }) => {
    const account = await harborPay(h, expect);
    await done(expect, owner(h), A.ResalePriceSet, { productKey: 'reputation-ai', brandId: brandId(h), price: usd(49), interval: 'month' }, 'reselling the branded app at 49');
    const acme = rest(h, ACME_ADMIN, 'Acme');
    const bought = await done(expect, acme, A.ResaleSubscribe, { productKey: 'reputation-ai' }, 'Acme buys the branded app');
    const paid = await deliver(h, account, { type: 'payment.succeeded', data: { paymentId: `pay_${randomUUID()}`, checkoutId: bought.checkoutId, amountMicros: 49_000_000, currency: 'USD' } });
    expect.ok(paid.ok, `the provider's report of the first payment is taken: ${said(paid)}`);
    expect.equal(running(h, bought.checkoutId).at(-1)?.price?.amountMicros ?? null, 49_000_000, 'the provider runs it at 49');
    await done(expect, owner(h), A.ResalePriceSet, { productKey: 'reputation-ai', brandId: brandId(h), price: usd(59), interval: 'month' }, 'a new price, 59');
    const after = running(h, bought.checkoutId).at(-1);
    expect.equal([after?.price?.amountMicros ?? null, after?.changed ?? null], [59_000_000, 'renewal'], 'the provider charges 59 from its renewal');
    const listed = (await done(expect, acme, A.ResaleProductsList, {}, "Acme's products")).products.find((p) => p.key === 'reputation-ai');
    expect.equal(listed?.subscription?.nextPrice?.amountMicros ?? null, 59_000_000, "Acme's product shows 59 as its next price");
  },

  'seats dropped before a per-seat renewal: the provider charges the seats counted for it': async ({ h, expect }) => {
    const tag = randomUUID().slice(0, 6);
    const team = await plan(h, expect, `Seats ${tag}`, { price: usd(25), perSeat: true });
    const acme = subId(h, 'Acme');
    const now = (await done(expect, owner(h), A.SeatsGet, { subAccountId: acme }, "Acme's subscription")).subscription;
    if (now && now.status !== 'ended') await done(expect, owner(h), A.PlanCancel, { subAccountId: acme }, "ending Acme's Client plan first");
    const assigned = await done(expect, owner(h), A.PlanAssign, { subAccountId: acme, clientPlanId: team.id }, 'assigning the per-seat plan');
    const paid = await deliver(h, assigned.subscription.paymentAccountId, { type: 'payment.succeeded', data: { paymentId: `pi_${tag}`, subscriptionId: assigned.subscription.id, amountMicros: 25_000_000, currency: 'USD' } });
    expect.ok(paid.ok, `the provider's report of the first payment is taken: ${said(paid)}`);
    const admin = rest(h, ACME_ADMIN, 'Acme');
    await done(expect, admin, PL.UsersInvite, { email: `seat-a-${tag}@example.com`, role: { builtIn: 'user' } }, 'inviting a first User');
    const second = await done(expect, admin, PL.UsersInvite, { email: `seat-b-${tag}@example.com`, role: { builtIn: 'user' } }, 'inviting a second');
    const grown = running(h, assigned.subscription.id).at(-1)?.quantity ?? 0;
    await done(expect, admin, PL.InvitationCancel, { id: second.id }, 'cancelling the second invitation');
    const before = await done(expect, owner(h), A.SeatsGet, { subAccountId: acme }, 'seats before the renewal');
    const end = Date.parse(before.subscription?.currentPeriodEnd ?? '');
    await h.clock.advance(end - h.clock.now() - 30 * MIN);
    const counted = await done(expect, owner(h), A.SeatsGet, { subAccountId: acme }, 'seats counted for the renewal');
    const atProvider = running(h, assigned.subscription.id).at(-1);
    expect.ok((atProvider?.quantity ?? grown) < grown, `the provider charges fewer seats than the ${grown} held after the invitations: ${JSON.stringify(atProvider)}`);
    expect.equal([atProvider?.quantity ?? null, atProvider?.changed ?? null], [counted.seatsAtRenewal, 'renewal'], 'the seats counted for the renewal, from the renewal');
  },

  'inviting onto a per-seat Client plan takes a paid seat still free at no charge, and adds one only once every paid seat is taken': async ({ h, expect }) => {
    const tag = randomUUID().slice(0, 6);
    await harborPay(h, expect);
    const made = await done(expect, owner(h), A.ClientsCreate, { name: `Free seats ${tag}`, timeZone: 'Europe/London' }, 'a new Sub-account');
    const used = (await done(expect, owner(h), A.SeatsGet, { subAccountId: made.id }, 'its Users')).users.used;
    const team = await plan(h, expect, `Free seats ${tag}`, { price: usd(20), perSeat: true, seats: used + 3 });
    const assigned = await done(expect, owner(h), A.PlanAssign, { subAccountId: made.id, clientPlanId: team.id }, 'assigning the per-seat plan, 3 seats past its Users');
    const subscriptionId = assigned.subscription.id;
    const paid = await deliver(h, assigned.subscription.paymentAccountId, {
      type: 'payment.succeeded',
      data: { paymentId: `pi_${tag}`, subscriptionId, amountMicros: 20_000_000 * (used + 3), currency: 'USD' },
    });
    expect.ok(paid.ok, `the provider's report of the first payment is taken: ${said(paid)}`);
    const here = (await h.signedIn(h.world.user(OWNER).email, { subAccountId: made.id })).driver('rest');
    const seats = () => done(expect, owner(h), A.SeatsGet, { subAccountId: made.id }, 'its seats');
    const lines = async () =>
      (await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM activity_log_lines WHERE record_id = $1', [subscriptionId])).rows[0]?.n ?? 0;
    const atProvider = () => JSON.stringify(running(h, subscriptionId));
    const start = { seats: (await seats()).subscription?.seats ?? null, lines: await lines(), provider: atProvider() };
    expect.equal(start.seats, used + 3, 'it has the seats paid for');
    for (const n of [1, 2, 3]) {
      const shown = await seats();
      expect.equal(shown.seatPrice, null, `no seat price is shown before invitation ${n}: a paid seat is free`);
      await done(expect, here, PL.UsersInvite, { email: `seat-${n}-${tag}@example.com`, role: { builtIn: 'user' } }, `invitation ${n}`);
      expect.equal(
        { seats: (await seats()).subscription?.seats ?? null, lines: await lines(), provider: atProvider() },
        start,
        `invitation ${n} takes a paid seat: the seats, the subscription's Activity log lines and the provider are as they were`,
      );
    }
    const full = await seats();
    expect.equal(full.seatPrice?.price.amountMicros ?? null, 20_000_000, 'with every paid seat taken, the seat price shows before the next invitation');
    await done(expect, here, PL.UsersInvite, { email: `seat-4-${tag}@example.com`, role: { builtIn: 'user' } }, 'invitation 4');
    const grown = running(h, subscriptionId).at(-1);
    expect.equal((await seats()).subscription?.seats ?? null, used + 4, 'the fourth adds a seat');
    expect.equal([grown?.quantity ?? null, grown?.changed ?? null], [used + 4, 'next-charge'], 'the provider charges it from the next charge');
    expect.ok((await lines()) > start.lines, 'the seat added is in the Activity log');
    const end = Date.parse(full.subscription?.currentPeriodEnd ?? '');
    await h.clock.advance(end - h.clock.now() - 30 * MIN);
    const counted = await seats();
    expect.ok(counted.seatsAtRenewal !== null && counted.seatsAtRenewal < used + 2, `the renewal counts fewer seats than the ${used + 4} held: ${counted.seatsAtRenewal}`);
    for (const n of [5, 6]) await done(expect, here, PL.UsersInvite, { email: `seat-${n}-${tag}@example.com`, role: { builtIn: 'user' } }, `invitation ${n}, in the last hour`);
    const raised = await seats();
    const renewal = running(h, subscriptionId).at(-1);
    expect.equal([raised.subscription?.seats ?? null, raised.seatsAtRenewal], [used + 4, used + 2], "the renewal's count is raised to its Users and waiting invitations, and no seat is added");
    expect.equal([renewal?.quantity ?? null, renewal?.changed ?? null], [used + 2, 'renewal'], 'the provider charges that many from the renewal');
  },

  'a paid booking whose provider event is lost is booked by the look at pending charges': async ({ h, expect }) => {
    const { calendar } = await paidCalendar(h, expect, { name: `Lost ${randomUUID().slice(0, 4)}` });
    let start = '';
    for (let n = 4; n < 11 && start === ''; n++) {
      const day = new Date(h.clock.now() + n * 86_400_000).toISOString().slice(0, 10);
      start = (await slotsOn(h, expect, calendar.id, day))[0]?.start ?? '';
    }
    if (start === '') throw new Error('the paid Calendar offers no slot in the week from four days on');
    const held = await done(expect, visitor(h), K.BookingCreate, { calendarId: calendar.id, person: ADA(h), start, timeZone: 'Europe/London' }, 'Ada books the paid calendar');
    const checkoutId = held.checkout?.id ?? '';
    h.fakes.payments.behaveNext('timeout-until-settled');
    await visitor(h).call('payments.checkouts.complete', { id: checkoutId, card: 'tok_fake_visa' }, { operationId: randomUUID() });
    const chargeId = h.fakes.payments.sent.at(-1)?.id ?? '';
    const booking = async () => (await h.pools.admin.query<{ status: string }>('SELECT status FROM bookings WHERE id = $1', [held.id])).rows[0]?.status ?? null;
    const payment = async () => (await h.pools.admin.query<{ status: string }>('SELECT status FROM payments.payments WHERE checkout_id = $1 ORDER BY created_at DESC LIMIT 1', [checkoutId])).rows[0]?.status ?? null;
    expect.equal([await booking(), await payment()], ['held', 'processing'], 'held, its payment processing');
    h.fakes.payments.settleUnknown();
    await eventLost(h, chargeId, () => looked(h, 3));
    expect.equal([await booking(), await payment()], ['booked', 'succeeded'], 'the look settles the payment and the booking is booked');
  },

  "a checkout charge the provider took whose answer and event are lost is settled by the look, and never failed": async ({ h, expect }) => {
    await paymentAccount(h, expect);
    const p = await product(h, expect, { name: `Lost answer ${randomUUID().slice(0, 6)}`, oneTime: usd(17), monthly: null });
    const co = expect.done<{ id: string }>(await payer(h).call('payments.checkouts.create', { items: [{ priceId: oneTime(p).id }], customer: { email: `buyer-${randomUUID()}@example.com` } }), 'a checkout');
    h.fakes.payments.behaveNext('timeout-until-settled');
    await payer(h).call('payments.checkouts.complete', { id: co.id, card: P.FAKE_CARD }, { operationId: randomUUID() });
    const chargeId = h.fakes.payments.sent.at(-1)?.id ?? '';
    const payment = async () => (await h.pools.admin.query<{ status: string; key: string | null }>('SELECT status, provider_key AS key FROM payments.payments WHERE checkout_id = $1 ORDER BY created_at DESC LIMIT 1', [co.id])).rows[0];
    expect.equal((await payment())?.status ?? null, 'processing', 'the payment waits for the provider');
    h.fakes.payments.settleUnknown();
    await eventLost(h, chargeId, async () => {
      await looked(h, 3);
      await looked(h, 70);
    });
    const after = await payment();
    const atProvider = h.fakes.payments.taken(`fake:${after?.key ?? ''}`);
    expect.equal(atProvider?.status ?? null, 'succeeded', 'the provider took the charge');
    expect.equal(after?.status ?? null, 'succeeded', 'the look finds it at the provider by its key and settles it as succeeded, never failed');
  },
};

export default checks;
