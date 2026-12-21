// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { draft, newCharge, oneTime, product, providerEvent, readInvoice, send, tokenOf } from '../_support/payments.ts';
import {
  ADMIN, M, MISSING, P, USER, asMissing, buyOffer, call, course, done, lastEntry, member, mentions, monthly, named, offer, openPortal, refused, rest, settle, usd, visitor, type SignedIn,
} from '../_support/memberships.ts';

const BASE = [
  'memberships.portal.update', 'memberships.portal.publish', 'memberships.portal.get', 'memberships.members.invite', 'memberships.auth.sign-in', 'memberships.links.send', 'conversations.send',
  'memberships.portal.invoices.list',
];
const INVOICE = [...BASE, 'payments.accounts.connect', 'payments.products.create', 'payments.invoices.create', 'payments.invoices.send', 'payments.invoices.pay', 'payments.invoices.pdf'];
const SUBSCRIPTION = [...BASE, 'memberships.offers.create', 'memberships.offers.publish', 'memberships.courses.create', 'memberships.courses.publish', 'memberships.checkout.start', 'payments.checkouts.complete', 'memberships.portal.subscriptions.cancel'];

export const uses: BindingFile['uses'] = {
  'memberships.portal.billing.ac1': INVOICE,
  'memberships.portal.billing.ac4': INVOICE,
  'memberships.portal.billing.ac5': INVOICE,
  'memberships.portal.billing.ac6': SUBSCRIPTION,
  'memberships.portal.billing.ac7': SUBSCRIPTION,
  'memberships.portal.billing.ac8': [...BASE, 'payments.estimates.create', 'payments.estimates.send', 'memberships.portal.estimates.decide'],
};

export const pending: BindingFile['pending'] = {
  'memberships.portal.billing.ac2': 'needs the member app on a phone (memberships.app.neutral), and the harness drives no mobile app',
  'memberships.portal.billing.ac3': 'needs the member app on a phone (memberships.app.neutral), and the harness drives no mobile app',
};

async function homeVisit(h: Harness, expect: Expect, name = 'Ada Lovelace') {
  await openPortal(h, expect, { invoices: true });
  const m = await member(h, expect, name, { open: false });
  const visit = await product(h, expect, { name: named('Home visit'), oneTime: usd(120), monthly: null });
  const made = await draft(h, expect, m.contact.id, { lines: [{ priceId: oneTime(visit).id, quantity: 1 }] });
  await send(h, expect, made.id);
  const row = (await done(expect, m.d, M.PortalInvoicesList, { invoiceId: made.id }, `${name} opening the invoice in her portal`)).invoices[0];
  if (!row) throw new Error('the invoice is not in the portal');
  return { m, invoice: made, row };
}

async function payOnPage(h: Harness, expect: Expect, payUrl: string, invoice: { id: string; paymentAccountId: string | null }, card: string) {
  const before = h.fakes.payments.sent.length;
  const paid = await call(visitor(h), P.InvoicePay, { token: tokenOf(payUrl), card });
  const charge = newCharge(h, before);
  if (paid.ok && charge && invoice.paymentAccountId) {
    await providerEvent(h, expect, invoice.paymentAccountId, { type: 'payment.succeeded', data: { paymentId: charge.id, amountMicros: charge.amountMicros, currency: charge.currency, invoiceId: invoice.id } });
  }
  return paid;
}

async function bobMonthly(h: Harness, expect: Expect, membersMayCancel: boolean) {
  await openPortal(h, expect, { invoices: true });
  await done(expect, rest(h, ADMIN), M.PortalUpdate, { membersMayCancel }, membersMayCancel ? 'letting Members cancel' : 'not letting Members cancel');
  await done(expect, rest(h, ADMIN), M.PortalPublish, {}, 'publishing the portal');
  const yoga = await course(h, expect, named('Yoga basics'));
  const gold = await offer(h, expect, named('Gold'), [{ kind: 'course', id: yoga.id }], monthly(30));
  const bob: SignedIn = await member(h, expect, 'Bob', { open: false });
  await buyOffer(h, expect, bob, gold.id);
  const sub = (await done(expect, bob.d, M.PortalInvoicesList, {}, 'Bob opening his billing')).subscriptions[0];
  if (!sub) throw new Error('Bob has no subscription in his portal');
  return { bob, gold, yoga, sub };
}

export default {
  'memberships.portal.billing.ac1': async ({ h, expect }) => {
    const { m: ada, invoice, row } = await homeVisit(h, expect);
    expect.equal([row.total.amountMicros, row.total.currency], [120_000_000, 'USD'], 'her portal shows the 120 USD invoice');
    expect.ok(row.payUrl !== null, 'with a link to pay it');
    const paid = await payOnPage(h, expect, row.payUrl ?? '', invoice, P.FAKE_CARD);
    expect.ok(paid.ok, `she pays it on Payments' hosted page with the fake provider's card token: ${JSON.stringify(paid).slice(0, 200)}`);
    await settle(h);
    const now = (await done(expect, ada.d, M.PortalInvoicesList, { invoiceId: invoice.id }, 'Ada opening it again')).invoices[0];
    expect.equal([now?.status, now?.payUrl ?? null], ['paid', null], 'the portal shows it paid');
    expect.equal((await readInvoice(h, expect, invoice.id)).status, 'paid', 'and so does Acme');
  },
  'memberships.portal.billing.ac4': async ({ h, expect }) => {
    const { invoice } = await homeVisit(h, expect, 'Bob');
    const ada = await member(h, expect, 'Ada Lovelace', { open: false });
    const before = h.fakes.payments.sent.length;
    asMissing(expect, await call(ada.d, M.PortalInvoicesList, { invoiceId: invoice.id }), await call(ada.d, M.PortalInvoicesList, { invoiceId: MISSING }), "Ada opening the payment page of Bob's invoice by its id");
    expect.equal(newCharge(h, before), null, 'nothing is charged');
    expect.ok((await readInvoice(h, expect, invoice.id)).status !== 'paid', "Bob's invoice stays unpaid");
  },
  'memberships.portal.billing.ac5': async ({ h, expect }) => {
    const { m: ada, invoice, row } = await homeVisit(h, expect);
    const paid = await payOnPage(h, expect, row.payUrl ?? '', invoice, P.FAKE_CARD_DECLINED);
    expect.ok(!paid.ok || (paid.data as { payment?: { status?: string } }).payment?.status !== 'succeeded', 'the payment does not go through');
    const message = paid.ok ? JSON.stringify(paid.data) : paid.error.message;
    mentions(expect, message, ['declined'], 'the portal says the card was declined');
    await settle(h);
    const now = (await done(expect, ada.d, M.PortalInvoicesList, { invoiceId: invoice.id }, 'Ada opening it again')).invoices[0];
    expect.ok(now?.status !== 'paid' && now?.payUrl !== null, 'the invoice stays unpaid, still payable');
    expect.ok((await readInvoice(h, expect, invoice.id)).status !== 'paid', 'in Acme too');
  },
  'memberships.portal.billing.ac6': async ({ h, expect }) => {
    const { bob, sub, yoga } = await bobMonthly(h, expect, true);
    expect.equal(sub.mayCancel, true, 'his portal lets him cancel');
    const ended = await done(expect, bob.d, M.PortalSubscriptionsCancel, { id: sub.id }, 'Bob cancelling it in the portal');
    expect.ok(sub.currentPeriodEnd !== null && new Date(ended.endsAt).getTime() === new Date(sub.currentPeriodEnd).getTime(), 'it ends at the end of the paid period');
    const lesson = yoga.modules[0]?.lessons[0]?.id ?? MISSING;
    expect.ok((await call(bob.d, M.LessonsGet, { id: lesson })).ok, "'Gold' stays open until then");
    const last = await lastEntry(h, sub.id);
    expect.equal([last.principalKind, last.principalId], ['member', bob.contact.id], "Acme's Activity log names Bob as a Member");
  },
  'memberships.portal.billing.ac7': async ({ h, expect }) => {
    const { bob, sub } = await bobMonthly(h, expect, false);
    expect.equal(sub.mayCancel, false, 'his portal shows no cancel');
    const message = refused(expect, await call(bob.d, M.PortalSubscriptionsCancel, { id: sub.id }), 'forbidden', 'Bob trying to cancel');
    mentions(expect, message, ['ask', 'cancel'], 'the portal shows how to ask Acme instead');
    const again = (await done(expect, bob.d, M.PortalInvoicesList, {}, 'Bob opening his billing again')).subscriptions.find((s) => s.id === sub.id);
    expect.equal([again?.status, again?.cancelAtPeriodEnd], [sub.status, false], 'nothing changes');
  },
  'memberships.portal.billing.ac8': async ({ h, expect }) => {
    await openPortal(h, expect, { invoices: true });
    const ada = await member(h, expect, 'Ada Lovelace', { open: false });
    const visit = await product(h, expect, { name: named('Home visit'), oneTime: usd(120), monthly: null });
    const expiresOn = new Date(h.clock.now() + 14 * 86_400_000).toISOString().slice(0, 10);
    const estimate = await done(expect, rest(h, USER), P.EstimateCreate, { contactIds: [ada.contact.id], lines: [{ priceId: oneTime(visit).id, quantity: 1 }], expiresOn }, 'an estimate for Ada');
    await done(expect, rest(h, USER), P.EstimateSend, { id: estimate.id, channels: ['email'] }, 'sending it');
    const listed = (await done(expect, ada.d, M.PortalInvoicesList, {}, 'Ada opening her billing')).estimates.find((e) => e.id === estimate.id);
    expect.ok(listed !== undefined, 'her portal shows the estimate');
    const decided = await done(expect, ada.d, M.PortalEstimatesDecide, { id: estimate.id, decision: 'accept' }, 'Ada accepting it in the portal');
    expect.equal(decided.status, 'accepted', 'accepted');
    const last = await lastEntry(h, estimate.id);
    expect.equal([last.principalKind, last.principalId], ['member', ada.contact.id], "Acme's record names Ada");
    expect.ok(Math.abs(new Date(decided.decidedAt).getTime() - h.clock.now()) < 60_000, 'with the time');
  },
} satisfies Bindings;
