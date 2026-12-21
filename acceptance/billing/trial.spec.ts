// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { signedUp, signedInAs } from '../account/helpers-accounts.ts';
import { AGENCY, BL, CARD_1881, CARD_4242, DAY, FREE, STUDIO, addsUp, billing, chargesSince, invoices, ownerOf, passPeriod, withoutCard } from '../_support/billing.ts';
import { OWNER, withoutRight } from '../_support/money.ts';
import { call, done, entries, forbidden, ident, loggedBy, mentions, passTo, refused } from '../_support/steps.ts';

export const uses: BindingFile['uses'] = {
  'billing.trial.ac5': ['accounts.signup.create'],
  'billing.trial.ac6': ['accounts.signup.create'],
};

async function northwind(h: Harness, who: string, kind?: 'agency' | 'single-business') {
  const email = ident(h, `${who}@northwind.example`);
  const made = await signedUp(h, { accountName: `Northwind Digital ${email.split('@')[0]}`, email, ...(kind === undefined ? {} : { kind }) });
  return { made, email, owner: await signedInAs(h, email) };
}

export default {
  'billing.trial.ac1': async ({ h, expect }) => {
    const owner = ownerOf(h);
    const mark = h.fakes.payments.sent.length;
    await withoutCard(h, 'Harbor');
    const before = await billing(h, expect);
    expect.equal([before.status, before.trialUsed, before.card], ['none', false, null], 'Harbor has never had a Plan, nor a card');
    const started = await done(expect, owner, BL.SubscriptionStart, { planId: AGENCY, paymentMethodToken: CARD_4242 }, 'the Owner starts the Agency Plan with a new card');
    expect.equal(started.invoice, null, 'no invoice while the trial runs');
    const b = started.billing;
    expect.equal([b.status, b.plan?.id, b.card?.last4], ['trialing', AGENCY, '4242'], 'Harbor is on a trial of the Plan, the card shown by its last four digits');
    const days = (Date.parse(b.trialEndsAt ?? '') - h.clock.now()) / DAY;
    expect.ok(days > 13.99 && days <= 14, `the trial ends in 14 days (${days})`);
    expect.equal(chargesSince(h, mark).length, 0, 'nothing is charged');
    expect.ok(b.subscriptionId !== null, 'the Plan has an id');
    await loggedBy(h, expect, b.subscriptionId ?? '', OWNER, 'starting the Plan');
  },
  'billing.trial.ac2': async ({ h, expect }) => {
    const b = await billing(h, expect);
    expect.equal(b.status, 'trialing', "Harbor's trial is under way");
    const trialEnd = b.trialEndsAt ?? '';
    const mark = h.fakes.payments.sent.length;
    const after = await passPeriod(h, expect);
    const charged = chargesSince(h, mark);
    expect.equal(charged.length, 1, 'the card is charged once');
    const [inv] = await invoices(h, expect);
    expect.ok(inv !== undefined, 'an invoice is issued');
    if (!inv) return;
    expect.equal([inv.status, inv.lines.map((l) => [l.kind, l.amount.amountMicros])], ['paid', [['plan', 99_000_000]]], "a paid invoice of 99 USD for the Plan: Agency's founding price, kept by the place its trial took");
    addsUp(expect, inv, 'the first invoice');
    expect.equal(charged[0]?.amountMicros, inv.total.amountMicros, 'the charge is 99 USD plus tax');
    expect.ok(inv.receiptId !== null && inv.paymentId === charged[0]?.id, 'with its receipt and the payment');
    expect.equal([after.status, after.currentPeriodStart, inv.periodStart], ['active', trialEnd, trialEnd], 'the first period begins where the trial ended');
  },
  'billing.trial.ac3': async ({ h, expect }) => {
    await withoutCard(h, 'Juniper');
    const juniper = ownerOf(h, 'Juniper');
    const message = refused(expect, await call(juniper, BL.SubscriptionStart, { planId: STUDIO }), 'invalid_input', 'starting the Studio Plan with no card', 'paymentMethodToken');
    mentions(expect, message, ['card'], 'the error says a card is needed');
    const b = await billing(h, expect, juniper);
    expect.equal([b.status, b.trialUsed, b.plan], ['none', false, null], 'no Plan or trial starts');
  },
  'billing.trial.ac4': async ({ h, expect }) => {
    const before = await billing(h, expect);
    const mark = h.fakes.payments.sent.length;
    await withoutRight(h, 'billing', 'edit', async () => {
      for (const d of h.as('Sam', { subAccount: null }).drivers) forbidden(expect, await call(d, BL.SubscriptionStart, { planId: STUDIO, paymentMethodToken: CARD_1881 }), `over ${d.surface}`);
    });
    const after = await billing(h, expect);
    expect.equal([after.status, after.plan?.id, after.card?.last4], [before.status, before.plan?.id, before.card?.last4], 'nothing starts or changes');
    expect.equal(chargesSince(h, mark).length, 0, 'nothing is charged');
  },
  'billing.trial.ac5': async ({ h, expect }) => {
    const { made, owner } = await northwind(h, 'pat', 'single-business');
    const b = await billing(h, expect, owner);
    expect.equal(
      [b.status, b.plan?.id, b.plan?.price.amountMicros, b.plan?.subAccountLimit, b.card?.last4, b.trialEndsAt, b.trialUsed],
      ['active', FREE, 0, 1, '4242', null, false],
      'Northwind Digital is on Free (0 USD, 1 Sub-account) with its card on file, no trial running and its trial kept for a paid Plan',
    );
    expect.equal(h.fakes.payments.sent.filter((c) => c.customer === made.id).length, 0, 'nothing is charged');
    expect.ok((await entries(h, b.subscriptionId ?? '')).length >= 1, 'and its Activity log has the start');
  },
  'billing.trial.ac6': async ({ h, expect }) => {
    const { made, email, owner } = await northwind(h, 'robin');
    const start = await billing(h, expect, owner);
    expect.equal([start.status, start.plan?.id, start.card?.last4], ['active', FREE, '4242'], 'the sign-up is on Free with its card on file');
    const end = Date.parse(start.currentPeriodEnd ?? '');
    const mark = h.fakes.email.sent.length;
    const asked = () => h.fakes.email.sent.slice(mark).filter((m) => m.to.some((to) => to.toLowerCase() === email.toLowerCase()) && JSON.stringify(m).includes('Add a card')).length;
    for (const at of [end - DAY, end + 60_000, end + 32 * DAY]) {
      await passTo(h, at);
      await new Promise((resolve) => setTimeout(resolve, 500));
      const b = await billing(h, expect, owner);
      expect.equal([b.status, b.plan?.id, b.suspended, b.pastDueSince, b.openInvoiceId, asked()], ['active', FREE, false, null, null, 0], `${new Date(at).toISOString()}: still on Free, never past due or suspended, no email asks for a card`);
    }
    expect.equal((await done(expect, owner, BL.InvoicesList, { limit: 50 }, 'its invoices')).invoices.length, 0, 'no invoice is issued');
    expect.equal(h.fakes.payments.sent.filter((c) => c.customer === made.id).length, 0, 'and nothing was charged');
    const moved = await done(expect, owner, BL.PlanChange, { planId: STUDIO }, 'moving to Studio with the card on file');
    const days = (Date.parse(moved.billing.trialEndsAt ?? '') - h.clock.now()) / DAY;
    expect.equal([moved.billing.status, moved.billing.plan?.id, moved.invoice], ['trialing', STUDIO, null], "Studio's trial starts, with no invoice");
    expect.ok(days > 13.99 && days <= 14, `the trial ends in 14 days (${days})`);
    expect.equal(h.fakes.payments.sent.filter((c) => c.customer === made.id).length, 0, 'still nothing charged');
  },
} satisfies Bindings;
