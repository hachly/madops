// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { ACME_USER, OWNER, usd } from '../_support/money.ts';
import { CHECKOUT_TOOLS, P, oneTime, paymentAccount, product, visitor, withPaymentsRights } from '../_support/payments.ts';
import { bob, call, cast, done, forbidden, mentions, refused, rest, ident } from '../_support/steps.ts';

async function bobsCard(h: Harness, expect: Expect, amount: number) {
  const b = await bob(h, expect);
  return done(expect, rest(h, OWNER), P.GiftCardIssue, { amount: usd(amount), contactId: b.id }, `a gift card of ${amount} USD for Bob`);
}

async function order(h: Harness, expect: Expect, amount: number) {
  await paymentAccount(h, expect);
  const p = await product(h, expect, { name: `Order of ${amount}`, oneTime: usd(amount), monthly: null });
  return done(expect, visitor(h), P.CheckoutCreate, { items: [{ priceId: oneTime(p).id, quantity: 1 }], customer: { email: ident(h, 'bob@example.com') } }, `a ${amount} USD order`);
}

const TOOLS = [...CHECKOUT_TOOLS, 'contacts.create'];

export const uses: BindingFile['uses'] = {
  'payments.gift-card.manage.ac2': TOOLS,
  'payments.gift-card.manage.ac3': TOOLS,
  'payments.gift-card.manage.ac4': ['contacts.create'],
  'payments.gift-card.manage.ac5': ['contacts.create'],
};

export const pending: BindingFile['pending'] = {
  'payments.gift-card.manage.ac1':
    'not offered: no gift card is sold yet, only issued by staff: no product or price is a gift card, paying a checkout issues none, and an order form has no field for who the card is for',
};

export default {
  'payments.gift-card.manage.ac2': async ({ h, expect }) => {
    const card = await bobsCard(h, expect, 50);
    const checkout = await order(h, expect, 30);
    const paid = await done(expect, visitor(h), P.CheckoutComplete, { id: checkout.id, giftCardCode: card.code }, 'Bob pays with the gift card');
    expect.equal(paid.order?.status, 'paid', 'the order is paid');
    const rest20 = await done(expect, rest(h, ACME_USER), P.GiftCardRedeem, { code: card.code, amount: usd(20) }, 'spending what is left');
    expect.equal(rest20.balance.amountMicros, 0, 'the card held 20 USD');
  },
  'payments.gift-card.manage.ac3': async ({ h, expect }) => {
    const card = await bobsCard(h, expect, 20);
    const [a, b] = await Promise.all([order(h, expect, 20), order(h, expect, 20)]);
    const results = await Promise.all([a, b].map((c) => call(visitor(h), P.CheckoutComplete, { id: c.id, giftCardCode: card.code })));
    expect.equal(results.filter((r) => r.ok).length, 1, 'one is paid by the card');
    const other = results.find((r) => !r.ok);
    if (other) {
      const message = refused(expect, other, 'invalid_input', 'the other is asked for another way to pay', 'giftCardCode');
      mentions(expect, message, ['another'], 'it asks for another way to pay');
    }
    refused(expect, await call(rest(h, ACME_USER), P.GiftCardRedeem, { code: card.code, amount: usd(0.01) }), 'invalid_input', 'the balance never goes below zero', 'amount');
  },
  'payments.gift-card.manage.ac4': async ({ h, expect }) => {
    const card = await bobsCard(h, expect, 20);
    const message = refused(expect, await call(rest(h, ACME_USER), P.GiftCardRedeem, { code: card.code, amount: usd(25) }), 'invalid_input', 'redeeming 25 USD at the counter', 'amount');
    mentions(expect, message, ['20'], 'the error says 20 USD is left');
  },
  'payments.gift-card.manage.ac5': async ({ h, expect }) => {
    const cy = await cast(h, expect, 'Cy');
    await withPaymentsRights(h, ['view'], async () => {
      for (const d of h.as('Sam', { subAccount: 'Acme' }).drivers) forbidden(expect, await call(d, P.GiftCardIssue, { amount: usd(25), contactId: cy.id }), `over ${d.surface}`);
    });
  },
} satisfies Bindings;
