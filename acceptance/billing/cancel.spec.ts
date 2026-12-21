// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { AGENCY, BILLING_TOOLS, BL, CARD_4242, STUDIO, billing, chargesSince, freshPeriod, intoPeriod, invoices, makeClients, onPlan, ownerOf, passPeriod, touchAll } from '../_support/billing.ts';
import { ACME_USER, HARBOR_ADMIN, JUNIPER_OWNER, OWNER, accountScope } from '../_support/money.ts';
import { C, R, approvalOf, call, done, entries, forbidden, loggedBy, passTo, rest, undoLast } from '../_support/steps.ts';
import * as A from '../contracts/account.ts';

const DAY = 86_400_000;

const SETUP = [...BILLING_TOOLS, 'contacts.create', 'contacts.list', 'clients.create', 'activity-log.undo'];

export const uses: BindingFile['uses'] = {
  'billing.cancel.ac1': SETUP,
  'billing.cancel.ac2': SETUP,
  'billing.cancel.ac3': SETUP,
  'billing.cancel.ac4': SETUP,
  'billing.cancel.ac5': SETUP,
  'billing.cancel.ac6': SETUP,
  'billing.cancel.ac7': SETUP,
  'billing.cancel.ac8': [...SETUP, 'accounts.close', 'accounts.reopen'],
  'billing.cancel.ac9': [...SETUP, 'approvals.get'],
};

async function uncancel(h: Harness, expect: Expect): Promise<void> {
  const b = await billing(h, expect);
  if (b.cancelAt !== null) await undoLast(h, expect, ownerOf(h), b.subscriptionId ?? '', 'undoing the cancel');
}

export default {
  'billing.cancel.ac1': async ({ h, expect }) => {
    await onPlan(h, expect, AGENCY);
    const b = await intoPeriod(h, expect, 5);
    const refunds = h.fakes.payments.refunds.length;
    try {
      const out = await done(expect, ownerOf(h), BL.SubscriptionCancel, {}, 'the Owner cancels the Plan');
      expect.equal([out.cancelAt, out.status, out.suspended], [b.currentPeriodEnd, 'active', false], "it ends at the period's end and works until then");
      expect.equal(h.fakes.payments.refunds.length, refunds, 'nothing is refunded');
      await done(expect, rest(h, ACME_USER, 'Acme'), C.ContactList, { limit: 1 }, "Acme's staff keep working");
      await loggedBy(h, expect, out.subscriptionId ?? '', OWNER, 'the cancel');
    } finally {
      await uncancel(h, expect);
    }
  },
  'billing.cancel.ac2': async ({ h, expect }) => {
    await onPlan(h, expect, AGENCY);
    if ((await billing(h, expect)).cancelAt === null) await done(expect, ownerOf(h), BL.SubscriptionCancel, {}, 'the Owner cancels the Plan');
    const b = await billing(h, expect);
    await undoLast(h, expect, ownerOf(h), b.subscriptionId ?? '', 'the Owner undoes the cancel');
    expect.equal((await billing(h, expect)).cancelAt, null, 'the cancel is undone');
    const mark = h.fakes.payments.sent.length;
    await passPeriod(h, expect);
    const [inv] = await invoices(h, expect);
    expect.equal(inv?.lines.map((l) => [l.kind, l.amount.amountMicros]), [['plan', 99_000_000]], 'the Plan renews as usual, at the founding price Harbor keeps');
    expect.equal(chargesSince(h, mark).map((c) => c.amountMicros), [inv?.total.amountMicros], 'charged 99 USD plus tax');
  },
  'billing.cancel.ac3': async ({ h, expect }) => {
    const b = await freshPeriod(h, expect, AGENCY);
    const made = await makeClients(h, expect, 98, `Last ${Date.now()}`);
    await touchAll(h, expect, ['Acme', 'Birch', 'Cedar', ...made.map((m) => m.name)]);
    const contacts = (await done(expect, rest(h, ACME_USER, 'Acme'), C.ContactList, { limit: 1 }, "Acme's Contacts")).count;
    await done(expect, ownerOf(h), BL.SubscriptionCancel, {}, 'the Owner cancels the Plan');
    const issued = (await invoices(h, expect)).length;
    const mark = h.fakes.payments.sent.length;
    await passTo(h, Date.parse(b.currentPeriodEnd ?? '') + 1_000);
    expect.equal((await invoices(h, expect)).length, issued, 'no last invoice is issued for the 101 active Sub-accounts');
    expect.equal(chargesSince(h, mark).length, 0, 'and nothing is charged for the Plan');
    const ended = await billing(h, expect);
    expect.equal([ended.status, ended.suspended], ['ended', true], 'the Plan has ended');
    forbidden(expect, await call(rest(h, ACME_USER, 'Acme'), C.ContactList, { limit: 1 }), "Harbor's staff reach only billing");
    const again = await done(expect, ownerOf(h), BL.SubscriptionStart, { planId: AGENCY }, 'later the Owner starts the Agency Plan again');
    expect.equal(
      [again.billing.status, again.invoice?.status, again.invoice?.subtotal.amountMicros, again.billing.plan?.launchPrice],
      ['active', 'paid', 199_000_000, null],
      'charged 199 USD plus tax at once: the Plan that ended gave its founding place up',
    );
    expect.equal((await done(expect, rest(h, ACME_USER, 'Acme'), C.ContactList, { limit: 1 }, "Acme's Contacts")).count, contacts, 'with every Contact kept');
  },
  'billing.cancel.ac4': async ({ h, expect }) => {
    await onPlan(h, expect, AGENCY);
    for (const d of h.as(HARBOR_ADMIN, { subAccount: null }).drivers) forbidden(expect, await call(d, BL.SubscriptionCancel, {}), `over ${d.surface}`);
    expect.equal((await billing(h, expect)).cancelAt, null, 'nothing changes');
  },
  'billing.cancel.ac5': async ({ h, expect }) => {
    await onPlan(h, expect, AGENCY);
    try {
      const first = await done(expect, ownerOf(h), BL.SubscriptionCancel, {}, 'the Owner cancels the Plan');
      const subscription = first.subscriptionId;
      if (!subscription) throw new Error('the cancel names no subscription');
      const logged = (await entries(h, subscription)).length;
      const again = await done(expect, ownerOf(h), BL.SubscriptionCancel, {}, 'the Owner cancels it again');
      expect.equal([again.cancelAt, again.status, again.suspended], [first.cancelAt, first.status, first.suspended], "nothing changes: the Plan still ends at the period's end");
      expect.equal((await entries(h, subscription)).length, logged, 'no new entry is logged');
    } finally {
      await uncancel(h, expect);
    }
  },
  'billing.cancel.ac6': async ({ h, expect }) => {
    const juniper = ownerOf(h, 'Juniper');
    const mark = h.fakes.payments.sent.length;
    const started = await done(expect, juniper, BL.SubscriptionStart, { planId: STUDIO, paymentMethodToken: CARD_4242 }, 'Juniper starts a trial of the Studio Plan');
    expect.equal(started.billing.status, 'trialing', 'Juniper is on a trial');
    await done(expect, juniper, BL.SubscriptionCancel, {}, 'the Owner cancels it');
    const ended = await passPeriod(h, expect, juniper);
    expect.equal(chargesSince(h, mark, 'Juniper').length, 0, 'nothing is ever charged');
    expect.equal((await invoices(h, expect, juniper)).length, 0, 'no invoice is issued');
    expect.equal([ended.status, ended.suspended], ['ended', true], 'the Plan ended');
    forbidden(expect, await call(rest(h, JUNIPER_OWNER, 'Juniper'), C.ContactList, { limit: 1 }), "Juniper's staff cannot work");
    await done(expect, juniper, BL.BillingGet, {}, 'but billing is reachable');
  },
  'billing.cancel.ac7': async ({ h, expect }) => {
    const juniper = ownerOf(h, 'Juniper');
    const b = await billing(h, expect, juniper);
    expect.equal([b.status, b.trialUsed], ['ended', true], "Juniper's trial ended after a cancel");
    const mark = h.fakes.payments.sent.length;
    const again = await done(expect, juniper, BL.SubscriptionStart, { planId: STUDIO }, 'the Owner starts the Studio Plan again');
    expect.equal([again.billing.status, again.billing.trialEndsAt, again.billing.suspended], ['active', null, false], 'there is no second trial');
    const charged = chargesSince(h, mark, 'Juniper');
    expect.equal(charged.length, 1, 'the card is charged at once');
    const inv = again.invoice;
    expect.ok(inv !== null && inv.status === 'paid' && inv.subtotal.amountMicros === 19_000_000, `19 USD before tax: ${JSON.stringify(inv?.subtotal)}`);
    expect.equal(charged[0]?.amountMicros, inv?.total.amountMicros, 'plus tax');
    await done(expect, rest(h, JUNIPER_OWNER, 'Juniper'), C.ContactList, { limit: 1 }, "Juniper's staff can work again");
  },
  'billing.cancel.ac8': async ({ h, expect }) => {
    const b = await onPlan(h, expect, STUDIO, 'Juniper');
    const juniper = ownerOf(h, 'Juniper');
    const before = (await invoices(h, expect, juniper)).length;
    const end = Date.parse(b.currentPeriodEnd ?? '');
    await passTo(h, end - DAY);
    await done(expect, juniper, A.AccountsClose, { confirmName: 'Juniper' }, 'the Owner closes Juniper');
    const mark = h.fakes.payments.sent.length;
    await passTo(h, end + 60_000);
    expect.equal(chargesSince(h, mark, 'Juniper').length, 0, 'nothing is charged');
    await done(expect, accountScope(h, 'Owner of Juniper'), A.AccountsReopen, {}, 'reopening Juniper to look');
    expect.equal((await invoices(h, expect, juniper)).length, before, 'no invoice was issued');
  },
  'billing.cancel.ac9': async ({ h, expect }) => {
    await onPlan(h, expect, AGENCY);
    const assistant = h.assistant(OWNER, { subAccount: null }).driver('mcp');
    const approvalId = approvalOf(expect, await call(assistant, BL.SubscriptionCancel, {}), 'the assistant cancels the Plan');
    expect.equal((await done(expect, assistant, R.ApprovalGet, { id: approvalId }, 'polling')).status, 'waiting', 'it waits in the Approvals list');
    const mark = h.fakes.payments.sent.length;
    expect.equal((await billing(h, expect)).cancelAt, null, 'the Plan is not cancelled');
    await passPeriod(h, expect);
    expect.equal(chargesSince(h, mark).length, 1, 'and keeps renewing until someone approves');
  },
} satisfies Bindings;
