// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { ACME_ADMIN, ACME_USER, BIRCH_ADMIN, OWNER, usd, withoutRight } from '../_support/money.ts';
import {
  P, SUBSCRIPTION_TOOLS, addCardOnPage, attentionAbout, bankOf, entriesBy, firstReceipt, monthly, passDays, passPeriodEnd, product, readSubscription, savedCard, statusBecomes, subscription, subscriptionPayments, succeeded, twoReady,
  withPaymentsRights,
} from '../_support/payments.ts';
import { R, ada, approvalOf, call, done, forbidden, ident, mentions, poll, refused, rest } from '../_support/steps.ts';

const ACCOUNTS = ['payments.accounts.connect', 'payments.accounts.list', 'payments.accounts.set-default', 'payments.events.receive'];
const RENEW = [...SUBSCRIPTION_TOOLS, 'payments.subscriptions.cancel', 'payments.transactions.list', 'payments.settings.update', 'needs-attention.list'];

async function linkTo(h: Harness, mark: number, what: string): Promise<{ text: string; link: string }> {
  return poll(async () => {
    for (const m of h.fakes.email.sent.slice(mark).filter((x) => x.to.includes(ident(h, 'ada@example.com'))).reverse()) {
      const text = `${m.subject} ${m.text ?? ''} ${m.html ?? ''}`;
      const link = /https?:\/\/[^\s"'<>]+/.exec(`${m.text ?? ''} ${m.html ?? ''}`)?.[0];
      if (link) return { text, link };
    }
    return null;
  }, what, 15_000);
}

async function retries(h: Harness, expect: Expect, thenCancel: boolean): Promise<void> {
  await done(expect, rest(h, ACME_ADMIN), P.SettingsUpdate, { retries: { afterDays: [1, 3, 5], thenCancel } }, `Acme retries after 1, 3 and 5 days, then ${thenCancel ? 'cancels' : 'leaves it unpaid'}`);
}

export const uses: BindingFile['uses'] = {
  'payments.subscription.manage.ac1': SUBSCRIPTION_TOOLS,
  'payments.subscription.manage.ac2': SUBSCRIPTION_TOOLS,
  'payments.subscription.manage.ac3': SUBSCRIPTION_TOOLS,
  'payments.subscription.manage.ac4': SUBSCRIPTION_TOOLS,
  'payments.subscription.manage.ac5': SUBSCRIPTION_TOOLS,
  'payments.subscription.manage.ac6': SUBSCRIPTION_TOOLS,
  'payments.subscription.manage.ac7': SUBSCRIPTION_TOOLS,
  'payments.subscription.move.ac3': [...SUBSCRIPTION_TOOLS, ...ACCOUNTS, 'payments.subscriptions.cancel'],
  'payments.subscription.move.ac4': [...SUBSCRIPTION_TOOLS, ...ACCOUNTS, 'payments.subscriptions.cancel', 'approvals.get'],
  'payments.subscription.move.ac1': [...RENEW, ...ACCOUNTS, 'payments.subscriptions.move', 'conversations.send'],
  'payments.subscription.move.ac2': [...RENEW, ...ACCOUNTS, 'payments.subscriptions.move', 'conversations.send'],
  'payments.subscription.renew.ac1': RENEW,
  'payments.subscription.renew.ac2': [...RENEW, 'conversations.send'],
  'payments.subscription.renew.ac3': [...SUBSCRIPTION_TOOLS, 'payments.subscriptions.cancel'],
  'payments.subscription.renew.ac4': [...RENEW, 'payments.subscriptions.retry'],
  'payments.subscription.renew.ac5': [...RENEW, 'conversations.send'],
  'payments.subscription.manage.ac8': [...RENEW, 'payments.subscriptions.pause'],
  'payments.subscription.manage.ac9': [...RENEW, 'payments.subscriptions.pause'],
  'payments.subscription.manage.ac10': [...RENEW, 'payments.subscriptions.pause', 'activity-log.undo'],
  'payments.subscription.manage.ac11': [...RENEW, 'payments.subscriptions.update'],
  'payments.subscription.renew.ac6': RENEW,
  'payments.subscription.renew.ac7': RENEW,
  'payments.subscription.renew.ac8': [...RENEW, 'payments.subscriptions.retry'],
  'payments.subscription.renew.ac9': RENEW,
};

const DAY = 86_400_000;
const dayOf = (at: number | string) => new Date(at).toISOString().slice(0, 10);

async function clockTo(h: Harness, at: number): Promise<void> {
  if (at > h.clock.now()) await h.clock.advance(at - h.clock.now());
}

function firstOf(h: Harness, k = 0): number {
  const now = new Date(h.clock.now());
  return Date.UTC(now.getUTCFullYear(), now.getUTCMonth() + 1 + k, 1, 12);
}

async function paidAfter(h: Harness, expect: Expect, contactId: string, subscriptionId: string, before: number, what: string): Promise<number> {
  const list = await poll(async () => {
    const now = await succeeded(h, expect, contactId, subscriptionId);
    return now.length > before ? now : null;
  }, what, 10_000);
  return list.at(-1)?.amount.amountMicros ?? 0;
}

const THIRTY = 30_000_000;
const MINUTE = 60_000;

async function thirtyAMonth(h: Harness, expect: Expect) {
  const a = await ada(h, expect);
  const card = await savedCard(h, expect, a.id);
  const p = await product(h, expect, { name: `Monthly plan ${randomUUID().slice(0, 6)}`, oneTime: null, monthly: usd(30) });
  const mails = h.fakes.email.sent.length;
  const made = await done(expect, rest(h, OWNER), P.SubscriptionCreate, { contactId: a.id, priceId: monthly(p).id, paymentMethodId: card.id }, "starting Ada's 30 USD monthly subscription");
  await firstReceipt(h, made.payment, a.email, mails);
  return { sub: made.subscription, contactId: a.id };
}

function unanswered(h: Harness, contactId: string) {
  const fake = h.fakes.payments;
  const original = fake.charge;
  let armed = true;
  let asked = 0;
  fake.charge = async (charge) => {
    if (charge.customer === contactId) {
      asked++;
      if (armed) {
        armed = false;
        fake.behaveNext('timeout-until-settled');
      }
    }
    return original.call(fake, charge);
  };
  return {
    asked: () => asked,
    taken: () => fake.sent.filter((c) => c.customer === contactId && c.amountMicros === THIRTY).length,
    answer: () => fake.settleUnknown(),
    restore() {
      fake.charge = original;
    },
  };
}

async function renewalUnanswered(h: Harness, expect: Expect) {
  const { sub, contactId } = await thirtyAMonth(h, expect);
  const provider = unanswered(h, contactId);
  const mails = h.fakes.email.sent.length;
  try {
    expect.equal(provider.taken(), 1, 'her first month is taken');
    await passPeriodEnd(h, expect, sub.id);
    await poll(async () => (provider.taken() === 2 ? true : null), `the provider taking her renewal (it was asked ${provider.asked()} times and took ${provider.taken()})`, 15_000);
    expect.ok(provider.asked() >= 2, `the provider is asked again at once, and does not answer then either (asked ${provider.asked()} times)`);
  } catch (error) {
    provider.restore();
    throw error;
  }
  const mailed = () => h.fakes.email.sent.slice(mails).filter((m) => m.to.includes(ident(h, 'ada@example.com'))).map((m) => m.subject);
  const waits = async (when: string) => {
    const now = await readSubscription(h, expect, sub.id);
    expect.equal([now.status, now.currentPeriodEnd], ['active', sub.currentPeriodEnd], `${when}, her subscription stays active, not past due, and her period has not moved`);
    expect.equal((await succeeded(h, expect, contactId, sub.id)).length, 1, `${when}, no renewal is kept as paid`);
    expect.equal(mailed(), [], `${when}, Ada is emailed nothing`);
  };
  return { sub, contactId, provider, waits };
}

async function renewalPayments(h: Harness, expect: Expect, contactId: string, subscriptionId: string): Promise<string[]> {
  return (await subscriptionPayments(h, expect, contactId, subscriptionId)).slice(1).map((p) => `${p.status} ${p.amount.amountMicros / 1_000_000}`);
}

const cancelNow = (h: Parameters<Bindings[string]>[0]['h'], expect: Parameters<Bindings[string]>[0]['expect'], id: string) =>
  done(expect, rest(h, OWNER), P.SubscriptionCancel, { id, at: 'now' }, 'ending the subscription');

export default {
  'payments.subscription.manage.ac1': async ({ h, expect }) => {
    const { subscription: sub } = await subscription(h, expect);
    const cancelled = await done(expect, rest(h, ACME_USER), P.SubscriptionCancel, { id: sub.id, at: 'period-end' }, "cancelling at the period's end");
    expect.equal([cancelled.status, cancelled.cancelAtPeriodEnd, cancelled.currentPeriodEnd], ['active', true, sub.currentPeriodEnd], 'it stays active until the period ends and is not renewed');
  },
  'payments.subscription.manage.ac2': async ({ h, expect }) => {
    const { subscription: sub } = await subscription(h, expect);
    const user = rest(h, ACME_USER);
    const resumesOn = new Date(Date.parse(sub.currentPeriodEnd) + 61 * 86_400_000).toISOString().slice(0, 10);
    const paused = await done(expect, user, P.SubscriptionPause, { id: sub.id, action: 'pause', resumesOn }, 'pausing it for two months');
    expect.equal(paused.status, 'paused', 'no renewal is charged while it is paused');
    const charges = h.fakes.payments.sent.length;
    const resumed = await done(expect, user, P.SubscriptionPause, { id: sub.id, action: 'resume' }, 'resuming it');
    expect.equal(resumed.status, 'active', 'renewals start again after');
    expect.equal(h.fakes.payments.sent.length, charges, 'resuming charges nothing by itself');
    await cancelNow(h, expect, sub.id);
  },
  'payments.subscription.manage.ac3': async ({ h, expect }) => {
    const { subscription: sub, product: p } = await subscription(h, expect);
    const dearer = await product(h, expect, { name: 'Starter kit plus', oneTime: null, monthly: usd(39) });
    const out = await done(expect, rest(h, ACME_USER), P.SubscriptionUpdate, { id: sub.id, priceId: monthly(dearer).id }, 'moving Ada to a dearer monthly price');
    expect.equal(out.subscription.priceId, monthly(dearer).id, 'then the new price');
    const difference = 39_000_000 - monthly(p).amount.amountMicros;
    const prorated = out.proration?.total.amountMicros ?? -1;
    expect.ok(prorated > 0 && prorated <= difference, `her next invoice charges the difference for the rest of the month (${prorated} of at most ${difference})`);
    await cancelNow(h, expect, sub.id);
  },
  'payments.subscription.manage.ac4': async ({ h, expect }) => {
    const { subscription: sub } = await subscription(h, expect);
    await withPaymentsRights(h, ['view'], async () => {
      for (const d of h.as('Sam', { subAccount: 'Acme' }).drivers) forbidden(expect, await call(d, P.SubscriptionCancel, { id: sub.id, at: 'now' }), `over ${d.surface}`);
    });
    const still = await done(expect, rest(h, OWNER), P.SubscriptionCancel, { id: sub.id, at: 'now' }, 'the subscription was still running');
    expect.equal(still.id, sub.id, 'the subscription was unchanged by the refused call');
  },
  'payments.subscription.manage.ac5': async ({ h, expect }) => {
    const { subscription: sub } = await subscription(h, expect);
    await cancelNow(h, expect, sub.id);
    const message = refused(expect, await call(rest(h, ACME_USER), P.SubscriptionPause, { id: sub.id, action: 'resume' }), 'invalid_input', 'resuming a cancelled subscription', 'id');
    mentions(expect, message, ['new subscription'], 'the error says to start a new subscription');
  },
  'payments.subscription.manage.ac6': async ({ h, expect }) => {
    const { subscription: sub } = await subscription(h, expect);
    refused(expect, await call(rest(h, BIRCH_ADMIN, 'Birch'), P.SubscriptionCancel, { id: sub.id, at: 'now' }), 'not_found', "the Admin of Birch cancels Acme's subscription by id");
    const paused = await done(expect, rest(h, OWNER), P.SubscriptionPause, { id: sub.id, action: 'pause' }, 'the subscription is unchanged and still running');
    expect.equal(paused.status, 'paused', 'it was still active');
    await cancelNow(h, expect, sub.id);
  },
  'payments.subscription.manage.ac7': async ({ h, expect }) => {
    const { subscription: sub } = await subscription(h, expect);
    const assistant = h.assistant('Sam', { subAccount: 'Acme' });
    const operationId = randomUUID();
    const d = assistant.driver('mcp');
    const first = await d.call(P.SubscriptionPause.name, { id: sub.id, action: 'pause' }, { operationId, loseFirstReply: true });
    expect.ok(first.ok, `the retried pause answers: ${JSON.stringify(first)}`);
    const pauses = (await entriesBy(h, sub.id, 'connected-assistant', assistant.grant.id)).filter((e) => e.action === P.SubscriptionPause.name);
    expect.equal(pauses.length, 1, 'the subscription is paused once');
    expect.equal(pauses[0]?.onBehalfOf, h.world.user('Sam').id, 'and the Activity log names the assistant and its User');
    await cancelNow(h, expect, sub.id);
  },
  'payments.subscription.move.ac3': async ({ h, expect }) => {
    const [, second] = await twoReady(h, expect);
    const { subscription: sub } = await subscription(h, expect);
    await withoutRight(h, 'payments', 'manage-settings', async () => {
      for (const d of h.as('Sam', { subAccount: 'Acme' }).drivers) forbidden(expect, await call(d, P.SubscriptionMove, { id: sub.id, toPaymentAccountId: second.id }), `over ${d.surface}`);
    });
    const paused = await done(expect, rest(h, OWNER), P.SubscriptionPause, { id: sub.id, action: 'pause' }, 'reading the subscription');
    expect.equal(paused.paymentAccountId, sub.paymentAccountId, 'nothing changes');
    await cancelNow(h, expect, sub.id);
  },
  'payments.subscription.move.ac4': async ({ h, expect }) => {
    const [, second] = await twoReady(h, expect);
    const { subscription: sub } = await subscription(h, expect);
    const before = h.fakes.email.sent.length + h.fakes.sms.sent.length;
    const assistant = h.assistant(ACME_ADMIN, { subAccount: 'Acme' }).driver('mcp');
    const approvalId = approvalOf(expect, await call(assistant, P.SubscriptionMove, { id: sub.id, toPaymentAccountId: second.id }), 'the assistant moves the subscription');
    expect.equal((await done(expect, assistant, R.ApprovalGet, { id: approvalId }, 'polling')).status, 'waiting', 'it waits in the Approvals list');
    expect.equal(h.fakes.email.sent.length + h.fakes.sms.sent.length, before, 'nothing is sent to Ada until someone approves');
    await cancelNow(h, expect, sub.id);
  },
  'payments.subscription.move.ac1': async ({ h, expect }) => {
    const [first, second] = await twoReady(h, expect);
    const { subscription: sub, contactId } = await subscription(h, expect);
    try {
      expect.equal(sub.paymentAccountId, first.id, "Ada's monthly subscription is on Acme's first Payment account");
      const mark = h.fakes.email.sent.length;
      const moved = await done(expect, rest(h, ACME_ADMIN), P.SubscriptionMove, { id: sub.id, toPaymentAccountId: second.id }, 'moving it to the second account');
      const { link } = await linkTo(h, mark, 'the email that sends Ada the link to add her card');
      expect.equal(link, moved.cardUrl, 'the link she is sent is the card link of the move');
      await addCardOnPage(h, expect, moved.cardUrl, 'Ada adds her card through the link');
      const ready = await readSubscription(h, expect, sub.id);
      const next = ready.movedToId;
      if (next === null) throw new Error(`once Ada added her card the new subscription is ready, but the move names none (${JSON.stringify(ready)})`);
      const onFirst = (await subscriptionPayments(h, expect, contactId, sub.id)).length;
      await passPeriodEnd(h, expect, sub.id);
      const renewed = await poll(async () => {
        const list = await succeeded(h, expect, contactId, next);
        return list.length > 0 ? list : null;
      }, 'the next renewal on the second account', 10_000);
      expect.ok(renewed.every((p) => p.paymentAccountId === second.id), 'the next renewal is charged on the second account');
      expect.equal((await subscriptionPayments(h, expect, contactId, sub.id)).length, onFirst, 'and nothing more on the first');
      await statusBecomes(h, expect, sub.id, 'cancelled', "the old subscription ends at its period's end");
    } finally {
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.move.ac2': async ({ h, expect }) => {
    const [first, second] = await twoReady(h, expect);
    const { subscription: sub, contactId } = await subscription(h, expect);
    try {
      await done(expect, rest(h, ACME_ADMIN), P.SubscriptionMove, { id: sub.id, toPaymentAccountId: second.id }, 'starting to move it to the second account');
      const before = (await succeeded(h, expect, contactId, sub.id)).length;
      await passPeriodEnd(h, expect, sub.id);
      const renewed = await poll(async () => {
        const list = await succeeded(h, expect, contactId, sub.id);
        return list.length > before ? list : null;
      }, `the renewal of the old subscription while the move waits (its period ended at ${sub.currentPeriodEnd}, the harness clock is past it)`, 10_000);
      expect.equal(renewed.at(-1)?.paymentAccountId, first.id, 'the old subscription keeps renewing on the first account');
      const items = await attentionAbout(h, expect, [sub.id]);
      expect.ok(items.some((i) => /mov/i.test(`${i.title} ${i.detail}`)), `Needs attention lists the unfinished move, got ${JSON.stringify(items)}`);
    } finally {
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.renew.ac1': async ({ h, expect }) => {
    await retries(h, expect, false);
    const { subscription: sub, contactId } = await subscription(h, expect);
    const bank = bankOf(h, contactId);
    try {
      const paid = (await succeeded(h, expect, contactId, sub.id)).length;
      bank.decline(2);
      await passPeriodEnd(h, expect, sub.id);
      await statusBecomes(h, expect, sub.id, 'past-due', "Ada's renewal is declined");
      expect.ok((await attentionAbout(h, expect, [sub.id, contactId])).length > 0, 'staff see the failed payment in Needs attention');
      await passDays(h, 1);
      expect.equal(bank.attempts().length, 2, 'the first retry runs a day later, and is declined too');
      await passDays(h, 2);
      await statusBecomes(h, expect, sub.id, 'active', 'once the second retry succeeds, three days after, the subscription is active again');
      expect.equal((await succeeded(h, expect, contactId, sub.id)).length, paid + 1, 'with the payment of the second retry');
      expect.equal(await attentionAbout(h, expect, [sub.id, contactId]), [], 'and the Needs attention item closes');
    } finally {
      bank.restore();
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.renew.ac2': async ({ h, expect }) => {
    await retries(h, expect, true);
    const { subscription: sub, contactId } = await subscription(h, expect);
    const bank = bankOf(h, contactId);
    try {
      bank.decline(4);
      await passPeriodEnd(h, expect, sub.id);
      await statusBecomes(h, expect, sub.id, 'past-due', "Ada's renewal is declined");
      const mark = h.fakes.email.sent.length;
      await passDays(h, 1);
      await passDays(h, 2);
      await passDays(h, 2);
      expect.equal(bank.attempts().length, 4, 'the renewal and all three retries are tried, and declined');
      await statusBecomes(h, expect, sub.id, 'cancelled', 'after the last retry fails the subscription is cancelled');
      const { text } = await linkTo(h, mark, 'the email that tells Ada how to start again');
      mentions(expect, text, ['cancel', 'start'], 'Ada is told her subscription is cancelled and how to start again');
    } finally {
      bank.restore();
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.renew.ac3': async ({ h, expect }) => {
    const { subscription: sub } = await subscription(h, expect);
    const charges = h.fakes.payments.sent.length;
    await withPaymentsRights(h, ['view'], async () => {
      for (const d of h.as('Sam', { subAccount: 'Acme' }).drivers) forbidden(expect, await call(d, P.SubscriptionRetry, { id: sub.id }), `retrying by hand over ${d.surface}`);
    });
    expect.equal(h.fakes.payments.sent.length, charges, 'nothing is charged');
    await cancelNow(h, expect, sub.id);
  },
  'payments.subscription.renew.ac4': async ({ h, expect }) => {
    await retries(h, expect, false);
    const { subscription: sub, contactId } = await subscription(h, expect);
    const bank = bankOf(h, contactId);
    try {
      bank.decline(1);
      await passPeriodEnd(h, expect, sub.id);
      await statusBecomes(h, expect, sub.id, 'past-due', "Ada's renewal is declined");
      const before = bank.attempts().length;
      const release = bank.hold();
      const running = call(rest(h, ACME_ADMIN), P.SubscriptionRetry, { id: sub.id });
      await poll(async () => (bank.waiting() > 0 ? true : null), 'the first retry reaching the provider', 10_000);
      const second = call(rest(h, ACME_USER), P.SubscriptionRetry, { id: sub.id });
      const answered = await Promise.race([second, new Promise<null>((resolve) => setTimeout(() => resolve(null), 5_000))]);
      release();
      const again = answered ?? (await second);
      expect.ok(answered !== null, 'the retry by hand is answered at once, without waiting for the retry in progress');
      const message = refused(expect, again, 'invalid_input', 'retrying by hand while a retry is in progress', 'id');
      mentions(expect, message, ['already'], 'the error says a retry is already running');
      await running;
      expect.equal(bank.attempts().length - before, 1, 'at most one charge is made');
    } finally {
      bank.restore();
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.renew.ac5': async ({ h, expect }) => {
    await retries(h, expect, false);
    const { subscription: sub, contactId } = await subscription(h, expect);
    const bank = bankOf(h, contactId);
    try {
      const paid = (await succeeded(h, expect, contactId, sub.id)).length;
      bank.decline(1);
      const mark = h.fakes.email.sent.length;
      await passPeriodEnd(h, expect, sub.id);
      await statusBecomes(h, expect, sub.id, 'past-due', "Ada's renewal is declined");
      const { link } = await linkTo(h, mark, 'her failed payment email, with a link to update her card');
      await addCardOnPage(h, expect, link, 'Ada adds a new card through the link');
      await statusBecomes(h, expect, sub.id, 'active', 'the payment is retried at once on the new card');
      const payments = await succeeded(h, expect, contactId, sub.id);
      expect.equal(payments.length, paid + 1, 'one payment for the renewal');
      const after = await readSubscription(h, expect, sub.id);
      expect.ok(after.paymentMethodId !== sub.paymentMethodId, 'on the new card, which the subscription now uses');
    } finally {
      bank.restore();
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.manage.ac8': async ({ h, expect }) => {
    await clockTo(h, firstOf(h));
    const start = h.clock.now();
    const at = (k: number) => Date.UTC(new Date(start).getUTCFullYear(), new Date(start).getUTCMonth() + k, 1, 12);
    const { subscription: sub, contactId } = await subscription(h, expect);
    const bank = bankOf(h, contactId);
    try {
      const paid = (await succeeded(h, expect, contactId, sub.id)).length;
      await clockTo(h, at(0) + 14 * DAY);
      await done(expect, rest(h, ACME_USER), P.SubscriptionPause, { id: sub.id, action: 'pause' }, 'pausing it on the 15th');
      await clockTo(h, at(1) + DAY);
      const resumed = await done(expect, rest(h, ACME_USER), P.SubscriptionPause, { id: sub.id, action: 'resume' }, 'resuming it on the 2nd');
      expect.equal(bank.attempts(), [], 'nothing is charged for the period that ended while it was paused, or on resuming');
      expect.equal(dayOf(resumed.currentPeriodEnd), dayOf(at(2)), 'its next renewal is on the 1st of the month after');
      await passPeriodEnd(h, expect, sub.id);
      await paidAfter(h, expect, contactId, sub.id, paid, 'the renewal on the 1st of the month after');
      expect.equal(bank.attempts().length, 1, 'charged then, once');
    } finally {
      bank.restore();
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.manage.ac9': async ({ h, expect }) => {
    await clockTo(h, firstOf(h));
    const start = h.clock.now();
    const at = (k: number, day = 1, hour = 12) => Date.UTC(new Date(start).getUTCFullYear(), new Date(start).getUTCMonth() + k, day, hour);
    const { subscription: sub, contactId } = await subscription(h, expect);
    const bank = bankOf(h, contactId);
    try {
      const paid = (await succeeded(h, expect, contactId, sub.id)).length;
      await done(expect, rest(h, ACME_USER), P.SubscriptionPause, { id: sub.id, action: 'pause', resumesOn: dayOf(at(2, 10)) }, 'pausing it until the 10th of the month after next');
      await clockTo(h, at(2, 10, 17));
      const back = await statusBecomes(h, expect, sub.id, 'active', 'it is active again on the 10th');
      expect.equal(bank.attempts(), [], 'with nothing charged then, and no renewal charged while it was paused');
      expect.equal(dayOf(back.currentPeriodEnd), dayOf(at(3)), 'its next renewal is on the 1st after');
      await passPeriodEnd(h, expect, sub.id);
      await paidAfter(h, expect, contactId, sub.id, paid, 'the renewal on the 1st after');
    } finally {
      bank.restore();
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.manage.ac10': async ({ h, expect }) => {
    const { subscription: sub, contactId } = await subscription(h, expect);
    try {
      const paid = (await succeeded(h, expect, contactId, sub.id)).length;
      await done(expect, rest(h, ACME_USER), P.SubscriptionPause, { id: sub.id, action: 'pause' }, 'pausing it');
      await h.clock.advance(60_000);
      const { rows } = await h.pools.admin.query<{ id: string }>(
        `SELECT a.id FROM activity_log a JOIN activity_log_lines l ON l.account_id = a.account_id AND l.entry_id = a.id
          WHERE a.action = 'payments.subscriptions.pause' AND l.record_id = $1 ORDER BY a.at DESC LIMIT 1`,
        [sub.id],
      );
      const entryId = rows[0]?.id;
      if (!entryId) throw new Error('the pause left no Activity log entry naming the subscription');
      await done(expect, rest(h, ACME_USER), R.ActivityUndo, { entryId }, 'undoing the pause a minute later');
      const back = await readSubscription(h, expect, sub.id);
      expect.equal([back.status, back.currentPeriodEnd], ['active', sub.currentPeriodEnd], 'it is active again, with its period as it was');
      await passPeriodEnd(h, expect, sub.id);
      await paidAfter(h, expect, contactId, sub.id, paid, "its renewal at its period's end");
    } finally {
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.manage.ac11': async ({ h, expect }) => {
    const week = { interval: 'week', every: 1 } as const;
    const p = await done(expect, rest(h, OWNER), P.ProductCreate, { name: `Weekly box ${randomUUID().slice(0, 6)}`, prices: [{ amount: usd(70), recurring: week }, { amount: usd(140), recurring: week }] }, 'a weekly product at $70 and $140');
    const [cheap, dear] = [p.prices.find((x) => x.amount.amountMicros === 70_000_000), p.prices.find((x) => x.amount.amountMicros === 140_000_000)];
    if (!cheap || !dear) throw new Error('the weekly prices are not both there');
    const a = await ada(h, expect);
    const card = await savedCard(h, expect, a.id);
    const started = await done(expect, rest(h, OWNER), P.SubscriptionCreate, { contactId: a.id, priceId: cheap.id, paymentMethodId: card.id }, "Ada's weekly subscription at $70");
    try {
      await h.clock.advance(Math.round(3.5 * DAY));
      const moved = await done(expect, rest(h, ACME_USER), P.SubscriptionUpdate, { id: started.subscription.id, priceId: dear.id }, 'moving her to $140 a week, halfway through the week');
      const charged = moved.proration?.total.amountMicros ?? 0;
      expect.ok(Math.abs(charged - 35_000_000) <= 10_000, `her invoice charges $35, half the weekly difference (it charges ${charged / 1_000_000})`);
      const paid = (await succeeded(h, expect, a.id, started.subscription.id)).length;
      await passPeriodEnd(h, expect, started.subscription.id);
      expect.equal(await paidAfter(h, expect, a.id, started.subscription.id, paid, "the renewal at the week's end"), 140_000_000, "her next renewal is $140 at the week's end");
    } finally {
      await cancelNow(h, expect, started.subscription.id).catch(() => undefined);
    }
  },
  'payments.subscription.renew.ac6': async ({ h, expect }) => {
    const now = new Date(h.clock.now());
    const year = now.getUTCMonth() === 0 && now.getUTCDate() < 31 ? now.getUTCFullYear() : now.getUTCFullYear() + 1;
    await clockTo(h, Date.UTC(year, 0, 31, 12));
    const { subscription: sub, contactId } = await subscription(h, expect);
    try {
      const feb = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0) ? 29 : 28;
      const noon = (iso: string) => Math.abs(new Date(iso).getUTCHours() * 60 + new Date(iso).getUTCMinutes() - 12 * 60) <= 1;
      expect.ok(dayOf(sub.currentPeriodEnd) === `${year}-02-${feb}` && noon(sub.currentPeriodEnd), `it renews on the last day of February at noon (${sub.currentPeriodEnd})`);
      const paid = (await succeeded(h, expect, contactId, sub.id)).length;
      await passPeriodEnd(h, expect, sub.id);
      await paidAfter(h, expect, contactId, sub.id, paid, 'the renewal at the end of February');
      const march = await readSubscription(h, expect, sub.id);
      expect.ok(dayOf(march.currentPeriodEnd) === `${year}-03-31` && noon(march.currentPeriodEnd), `then on 31 March at noon (${march.currentPeriodEnd})`);
      await passPeriodEnd(h, expect, sub.id);
      await paidAfter(h, expect, contactId, sub.id, paid + 1, 'the renewal on 31 March');
      await new Promise((resolve) => setTimeout(resolve, 1_000));
      expect.equal((await succeeded(h, expect, contactId, sub.id)).length, paid + 2, 'once each');
    } finally {
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.renew.ac7': async ({ h, expect }) => {
    const { sub, contactId, provider, waits } = await renewalUnanswered(h, expect);
    try {
      await waits('while the provider has not answered');
      expect.equal(await attentionAbout(h, expect, [sub.id, contactId]), [], 'and Needs attention lists nothing about it');
      provider.answer();
      await h.clock.advance(MINUTE);
      const renewed = await poll(async () => {
        const now = await readSubscription(h, expect, sub.id);
        return Date.parse(now.currentPeriodEnd) > Date.parse(sub.currentPeriodEnd) ? now : null;
      }, 'her period moving on once the provider answered', 15_000);
      expect.equal(renewed.status, 'active', 'her subscription is active');
      expect.equal(await renewalPayments(h, expect, contactId, sub.id), ['succeeded 30'], 'it renews once, with one payment of 30 USD');
      await h.clock.advance(10 * MINUTE);
      await h.engine?.settle();
      expect.equal(provider.taken(), 2, 'the provider took one charge of 30 USD for the renewal, never two');
      expect.equal(await renewalPayments(h, expect, contactId, sub.id), ['succeeded 30'], 'and one payment is kept for it');
      expect.equal((await readSubscription(h, expect, sub.id)).currentPeriodEnd, renewed.currentPeriodEnd, 'her period moved on once');
    } finally {
      provider.restore();
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.renew.ac8': async ({ h, expect }) => {
    const { sub, contactId, provider, waits } = await renewalUnanswered(h, expect);
    try {
      await call(rest(h, ACME_USER), P.SubscriptionRetry, { id: sub.id });
      expect.equal(provider.taken(), 2, 'a retry by hand while the provider is silent charges nothing more');
      await waits('after that retry');
      provider.answer();
      const out = await done(expect, rest(h, ACME_USER), P.SubscriptionRetry, { id: sub.id }, 'retrying the payment by hand once the provider answers');
      expect.equal([out.payment?.status, out.payment?.amount.amountMicros], ['succeeded', THIRTY], 'the retry is answered with the renewal the provider took');
      expect.equal(out.subscription.status, 'active', 'her subscription is active');
      expect.ok(Date.parse(out.subscription.currentPeriodEnd) > Date.parse(sub.currentPeriodEnd), `her period moves on (${sub.currentPeriodEnd} to ${out.subscription.currentPeriodEnd})`);
      await h.clock.advance(10 * MINUTE);
      await h.engine?.settle();
      expect.equal(provider.taken(), 2, 'one charge of 30 USD for the renewal: it is not charged again');
      expect.equal(await renewalPayments(h, expect, contactId, sub.id), ['succeeded 30'], 'one payment is kept for it');
      expect.equal((await readSubscription(h, expect, sub.id)).currentPeriodEnd, out.subscription.currentPeriodEnd, 'and her period moved on once');
    } finally {
      provider.restore();
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
  'payments.subscription.renew.ac9': async ({ h, expect }) => {
    const { sub, contactId, provider } = await renewalUnanswered(h, expect);
    try {
      await h.clock.advance(DAY);
      await h.engine?.settle();
      const asked = provider.asked();
      await h.clock.advance(MINUTE);
      await h.engine?.settle();
      await h.clock.advance(5 * MINUTE);
      await h.engine?.settle();
      expect.equal(provider.asked(), asked, 'the provider is asked no more');
      expect.equal(provider.taken(), 2, 'so nothing is charged again');
      const items = await poll(async () => {
        const found = await attentionAbout(h, expect, [sub.id, contactId]);
        return found.length > 0 ? found : null;
      }, 'the Needs attention item about the unanswered renewal', 15_000);
      const text = items.map((i) => `${i.title} ${i.detail}`).join(' | ');
      mentions(expect, text, ['check', 'Payment account', 'retry'], 'Needs attention asks staff to check the payment in the Payment account and retry it if it was not taken');
      const now = await readSubscription(h, expect, sub.id);
      expect.equal(now.status, 'active', 'her subscription stays active, not past due');
    } finally {
      provider.restore();
      await cancelNow(h, expect, sub.id).catch(() => undefined);
    }
  },
} satisfies Bindings;
