// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { AGENCY, BILLING_TOOLS, BL, CARD_0005, CARD_1881, DAY, billing, chargesSince, declineNextCharge, invoice, onPlan, ownerOf, passPeriod, suspend } from '../_support/billing.ts';
import { ACME_USER, HARBOR_ADMIN, OWNER, accountScope, attentionLacks, attentionMentions } from '../_support/money.ts';
import { TEXTED_TOOLS, channelAccount, fresh, numberOf, textIn, waitFor } from '../_support/messaging.ts';
import { C, ada, call, done, forbidden, mentions, passTo, refused, rest, ident } from '../_support/steps.ts';
import { accountWallet } from '../_support/wallet-tools.ts';
import * as A from '../contracts/account.ts';

const SETUP = [...BILLING_TOOLS, 'contacts.list', 'clients.list', 'needs-attention.list', 'wallet.get'];

export const uses: BindingFile['uses'] = {
  'billing.dunning.ac1': SETUP,
  'billing.dunning.ac2': SETUP,
  'billing.dunning.ac3': SETUP,
  'billing.dunning.ac4': SETUP,
  'billing.dunning.ac5': SETUP,
  'billing.dunning.ac6': [...SETUP, ...TEXTED_TOOLS],
  'billing.dunning.ac7': SETUP,
  'billing.dunning.ac8': SETUP,
};

const contactsIn = async (h: Harness, expect: Expect, who: string, sub: string) => (await done(expect, rest(h, who, sub), C.ContactList, { limit: 1 }, `${who} opens ${sub}'s Contacts`)).count;

async function suspended(h: Harness, expect: Expect) {
  const b = await billing(h, expect);
  if (b.suspended && b.openInvoiceId !== null) return invoice(h, expect, b.openInvoiceId);
  return suspend(h, expect);
}

export default {
  'billing.dunning.ac1': async ({ h, expect }) => {
    const paid = await onPlan(h, expect, AGENCY);
    const contacts = await contactsIn(h, expect, ACME_USER, 'Acme');
    const wallet = (await accountWallet(h, expect)).balance;
    const ownerEmail = h.world.user(OWNER).email;
    const mails = h.fakes.email.sent.length;

    declineNextCharge(h);
    await passTo(h, Date.parse(paid.currentPeriodEnd ?? '') + 1_000);
    const due = await billing(h, expect);
    expect.equal([due.status, due.suspended], ['past_due', false], 'Harbor is past due and keeps working');
    const failedAt = Date.parse(due.pastDueSince ?? '');
    expect.ok(Math.abs(Date.parse(due.suspendsAt ?? '') - (failedAt + 7 * DAY)) < 60_000, 'it will be suspended 7 days after the first failure');
    await attentionMentions(expect, h, OWNER, ['payment'], "the Owner's Needs attention");
    await attentionMentions(expect, h, HARBOR_ADMIN, ['payment'], "the Admin's Needs attention");
    const told = h.fakes.email.sent.slice(mails).filter((m) => m.to.includes(ownerEmail));
    expect.ok(told.some((m) => /payment|declined|card/i.test(`${m.subject} ${m.text ?? ''} ${m.html ?? ''}`)), `the Owner is emailed about the failed payment: ${told.map((m) => m.subject).join(' | ')}`);
    await contactsIn(h, expect, ACME_USER, 'Acme');

    for (const days of [1, 3, 5]) {
      declineNextCharge(h);
      await passTo(h, failedAt + days * DAY + 60_000);
      const b = await billing(h, expect);
      expect.equal([b.status, b.suspended], ['past_due', false], `after the retry on day ${days} Harbor is still past due, not suspended`);
    }

    await passTo(h, failedAt + 7 * DAY + 60_000);
    const off = await billing(h, expect);
    expect.equal([off.status, off.suspended], ['past_due', true], 'Harbor is suspended on day 7');
    const inv = await invoice(h, expect, due.openInvoiceId ?? '');
    const offsets = inv.attempts.map((a) => Math.round((Date.parse(a.at) - failedAt) / DAY));
    expect.equal([inv.status, inv.attempts.map((a) => a.outcome), offsets], ['open', ['declined', 'declined', 'declined', 'declined'], [0, 1, 3, 5]], 'every attempt is on the invoice');
    forbidden(expect, await call(rest(h, ACME_USER, 'Acme'), C.ContactList, { limit: 1 }), "Acme's staff cannot work");

    const out = await done(expect, ownerOf(h), BL.PaymentMethodsSet, { token: CARD_1881 }, 'the Owner pays with a new card');
    expect.equal([out.invoice?.status, out.billing.status, out.billing.suspended], ['paid', 'active', false], 'Harbor is active again the moment the payment succeeds');
    expect.equal(await contactsIn(h, expect, ACME_USER, 'Acme'), contacts, "Acme's Contacts are exactly as before");
    expect.equal((await accountWallet(h, expect)).balance, wallet, 'and the Wallet balance');
    await attentionLacks(expect, h, OWNER, ['payment'], 'Needs attention no longer asks for payment');
  },
  'billing.dunning.ac2': async ({ h, expect }) => {
    const paid = await onPlan(h, expect, AGENCY);
    declineNextCharge(h);
    await passTo(h, Date.parse(paid.currentPeriodEnd ?? '') + 1_000);
    const due = await billing(h, expect);
    expect.equal(due.status, 'past_due', "Harbor's renewal was declined");
    const failedAt = Date.parse(due.pastDueSince ?? '');
    declineNextCharge(h);
    await passTo(h, failedAt + DAY + 60_000);
    await passTo(h, failedAt + 3 * DAY + 60_000);
    const inv = await invoice(h, expect, due.openInvoiceId ?? '');
    expect.equal([inv.status, inv.attempts.map((a) => a.outcome)], ['paid', ['declined', 'declined', 'paid']], 'the retry after 3 days pays the invoice');
    const b = await billing(h, expect);
    expect.equal([b.status, b.suspended, b.suspendedAt], ['active', false, null], 'Harbor is active and was never suspended');
    await attentionLacks(expect, h, OWNER, ['payment'], 'Needs attention no longer asks for payment');
    await passTo(h, failedAt + 8 * DAY);
    expect.equal((await billing(h, expect)).suspended, false, 'nor is it suspended later');
  },
  'billing.dunning.ac3': async ({ h, expect }) => {
    const open = await suspended(h, expect);
    declineNextCharge(h);
    const message = refused(expect, await call(ownerOf(h), BL.InvoicesPay, { id: open.id }), 'invalid_input', 'paying with the card declined again', 'id');
    mentions(expect, message, ['declined'], 'they see the decline reason');
    const b = await billing(h, expect);
    expect.equal([b.suspended, b.openInvoiceId, (await invoice(h, expect, open.id)).status], [true, open.id, 'open'], 'Harbor stays suspended with the invoice open');
  },
  'billing.dunning.ac4': async ({ h, expect }) => {
    await suspended(h, expect);
    const outcome = await call(rest(h, ACME_USER, 'Acme'), C.ContactList, { limit: 1 });
    const message = refused(expect, outcome, 'forbidden', "Acme's Contacts while Harbor is suspended");
    mentions(expect, message, ['unavailable'], 'the message says the service is unavailable');
    const text = JSON.stringify(outcome).toLowerCase();
    for (const word of ['invoice', 'plan', 'card', '199', '299', '99 usd', 'launch', 'founding', '4242', 'agency', 'past due', 'suspended']) expect.ok(!text.includes(word), `and says nothing of Harbor's Plan, invoice, card or our prices ("${word}")`);
  },
  'billing.dunning.ac5': async ({ h, expect }) => {
    const open = await suspended(h, expect);
    const admin = accountScope(h, HARBOR_ADMIN);
    const message = refused(expect, await call(admin, A.ClientsList, {}), 'forbidden', 'the client list while suspended');
    mentions(expect, message, ['suspended', 'invoice'], 'saying Harbor is suspended until the invoice is paid');
    expect.equal((await done(expect, admin, BL.BillingGet, {}, 'billing')).openInvoiceId, open.id, 'billing is shown');
    expect.equal((await done(expect, admin, BL.InvoicesGet, { id: open.id }, 'the open invoice')).status, 'open', 'and the open invoice');
  },
  'billing.dunning.ac6': async ({ h, expect }) => {
    await onPlan(h, expect, AGENCY);
    await channelAccount(h, expect, 'Acme main number');
    const contact = await ada(h, expect);
    await suspend(h, expect);
    const body = fresh('Are you open on Saturday?');
    await textIn(h, expect, { from: contact.phone ?? ident(h, '+12025550143'), to: numberOf('Acme main number'), body }, 'Ada texts Acme main number while Harbor is suspended');
    await onPlan(h, expect, AGENCY);
    await waitFor(h, expect, contact.id, (m) => m.direction === 'inbound' && m.body === body, 'the text in her conversation', 10_000, 'Acme Admin');
  },
  'billing.dunning.ac7': async ({ h, expect }) => {
    await onPlan(h, expect, AGENCY);
    declineNextCharge(h);
    await passPeriod(h, expect);
    const due = await billing(h, expect);
    expect.equal(due.status, 'past_due', 'Harbor is past due after the declined renewal');
    await attentionMentions(expect, h, OWNER, ['payment'], 'Needs attention asks for payment');
    const out = await done(expect, ownerOf(h), BL.PaymentMethodsSet, { token: CARD_0005 }, 'the Owner adds a new card');
    expect.equal([out.invoice?.id, out.invoice?.status, out.invoice?.paidWith?.last4], [due.openInvoiceId, 'paid', '0005'], 'the open invoice is charged to it at once');
    expect.equal([out.billing.status, out.billing.suspended, out.billing.openInvoiceId], ['active', false, null], 'Harbor is active again');
    await attentionLacks(expect, h, OWNER, ['payment'], 'Needs attention no longer asks for payment');
  },
  'billing.dunning.ac8': async ({ h, expect }) => {
    const harbor = await onPlan(h, expect, AGENCY);
    const juniper = await onPlan(h, expect, AGENCY, 'Juniper');
    const juniperOwner = ownerOf(h, 'Juniper');
    const harborId = h.world.account('Harbor').id;
    const ownerEmail = h.world.user(OWNER).email;
    const fake = h.fakes.payments;
    const original = fake.charge;
    let armed = true;
    let asked = 0;
    fake.charge = async (charge) => {
      if (charge.customer === harborId) {
        asked++;
        if (armed) {
          armed = false;
          fake.behaveNext('timeout-until-settled');
        }
      }
      return original.call(fake, charge);
    };
    try {
      const mark = fake.sent.length;
      const mails = h.fakes.email.sent.length;
      await passTo(h, Math.max(Date.parse(harbor.currentPeriodEnd ?? ''), Date.parse(juniper.currentPeriodEnd ?? '')) + 1_000);
      expect.equal(chargesSince(h, mark).length, 1, "the provider took Harbor's charge");
      expect.ok(asked >= 2, `it is asked again at once, and does not answer then either (asked ${asked} times)`);
      const waiting = await billing(h, expect);
      expect.equal([waiting.status, waiting.suspended, waiting.pastDueSince], ['active', false, null], 'while unanswered Harbor is not past due');
      await attentionLacks(expect, h, OWNER, ['payment'], 'while unanswered, Needs attention asks for no payment');
      const told = h.fakes.email.sent.slice(mails).filter((m) => m.to.includes(ownerEmail) && /payment|declined|card|past due/i.test(`${m.subject} ${m.text ?? ''}`));
      expect.equal(told.map((m) => m.subject), [], 'and the Owner is emailed nothing about a payment');
      const other = await billing(h, expect, juniperOwner);
      expect.equal([other.status, chargesSince(h, mark, 'Juniper').length], ['active', 1], "Juniper's renewal is charged as usual on the first run");
      expect.ok(Date.parse(other.currentPeriodEnd ?? '') > Date.parse(juniper.currentPeriodEnd ?? ''), `and its period moved on (${juniper.currentPeriodEnd ?? ''} to ${other.currentPeriodEnd ?? ''})`);
      await passTo(h, h.clock.now() + 60_000);
      expect.equal(chargesSince(h, mark).length, 1, 'a run while the provider is still silent takes nothing more');
      expect.equal((await billing(h, expect)).status, 'active', 'and Harbor is still not past due');
      fake.settleUnknown();
      await passTo(h, h.clock.now() + 60_000);
      const paid = await billing(h, expect);
      expect.equal([paid.status, paid.suspended, paid.openInvoiceId], ['active', false, null], 'once the provider answers Harbor is paid');
      expect.ok(Date.parse(paid.currentPeriodEnd ?? '') > Date.parse(harbor.currentPeriodEnd ?? ''), `its period moved on (${harbor.currentPeriodEnd ?? ''} to ${paid.currentPeriodEnd ?? ''})`);
      await passTo(h, h.clock.now() + 10 * 60_000);
      expect.equal(chargesSince(h, mark).length, 1, 'with one charge, never two');
      expect.equal(chargesSince(h, mark, 'Juniper').length, 1, 'and Juniper was charged once');
      await attentionLacks(expect, h, OWNER, ['payment'], 'Needs attention asks for no payment after');
    } finally {
      fake.charge = original;
      fake.settleUnknown();
    }
  },
} satisfies Bindings;
