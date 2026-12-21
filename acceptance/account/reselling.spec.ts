// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { A, SALE_TOOLS, brandId, harborPay, lastAction, owner, subId } from '../_support/account.ts';
import { ACME_ADMIN, ACME_USER, BIRCH_ADMIN, CEDAR_ADMIN, attentionMentions, deliver, money, usd, withoutRight } from '../_support/money.ts';
import { R, approvalOf, call, done, forbidden, mentions, refused, rest } from '../_support/steps.ts';
import type { Out } from '../contracts/shared.ts';

const APP = 'reputation-ai';

async function resell(h: Harness, expect: Expect, units = 49): Promise<void> {
  await harborPay(h, expect);
  const current = (await done(expect, owner(h), A.ResaleProductsList, {}, 'the products on offer')).products.find((p) => p.key === APP);
  const priced = current?.prices.find((p) => p.brandId === brandId(h));
  if (priced?.price.amountMicros === units * 1_000_000) return;
  await done(expect, owner(h), A.ResalePriceSet, { productKey: APP, brandId: brandId(h), price: usd(units), interval: 'month' }, `reselling the branded app at ${units} a month`);
}

async function offered(h: Harness, expect: Expect, who: string, sub: string): Promise<Out<typeof A.ResaleProductsList>['products'][number] | undefined> {
  return (await done(expect, rest(h, who, sub), A.ResaleProductsList, {}, `${sub}'s billing page`)).products.find((p) => p.key === APP);
}

async function ourPrice(h: Harness, expect: Expect): Promise<number> {
  const app = (await done(expect, owner(h), A.ResaleProductsList, {}, 'the products on offer')).products.find((p) => p.key === APP);
  if (!app?.ourPrice) throw new Error('the Account sees no price of ours for the branded app');
  return app.ourPrice.amountMicros;
}

async function buy(h: Harness, expect: Expect, who: string, sub: string, outcome: 'succeeded' | 'failed' = 'succeeded'): Promise<Out<typeof A.ResaleSubscribe>> {
  const bought = await done(expect, rest(h, who, sub), A.ResaleSubscribe, { productKey: APP }, `${who} buys the branded app`);
  const reported = await deliver(h, await harborPay(h, expect), {
    type: `payment.${outcome}`,
    data: { paymentId: `pay_${randomUUID()}`, checkoutId: bought.checkoutId, amountMicros: bought.price.amountMicros, currency: bought.price.currency, ...(outcome === 'failed' ? { reason: 'card_declined' } : {}) },
  });
  expect.ok(reported.ok, `the provider reports the payment ${outcome}: ${JSON.stringify(reported)}`);
  return bought;
}

const TOOLS = [...SALE_TOOLS, 'reselling.price.set', 'reselling.products.list'];

export const uses: BindingFile['uses'] = {
  'account.reselling.price.ac1': [...SALE_TOOLS],
  'account.reselling.price.ac2': [...SALE_TOOLS],
  'account.reselling.price.ac3': [...SALE_TOOLS],
  'account.reselling.price.ac5': [...SALE_TOOLS, 'reselling.subscribe'],
  'account.reselling.price.ac6': [...SALE_TOOLS, 'activity-log.undo'],
  'account.reselling.subscribe.ac1': [...TOOLS, 'revenue.get'],
  'account.reselling.subscribe.ac2': TOOLS,
  'account.reselling.subscribe.ac3': [...TOOLS, 'needs-attention.list'],
  'account.reselling.subscribe.ac4': TOOLS,
  'account.reselling.subscribe.ac5': TOOLS,
  'account.reselling.subscribe.ac6': [...TOOLS, 'approvals.get'],
};

export default {
  'account.reselling.price.ac1': async ({ h, expect }) => {
    await resell(h, expect, 49);
    const app = await offered(h, expect, ACME_ADMIN, 'Acme');
    expect.ok(app !== undefined, "Acme's billing page offers the branded app");
    expect.equal(app?.prices.map((p) => [p.brandId, p.price.amountMicros, p.interval]), [[brandId(h), 49_000_000, 'month']], 'at 49 a month under the Brand');
    expect.equal(app?.ourPrice, null, 'with no mention of our price');
  },
  'account.reselling.price.ac2': async ({ h, expect }) => {
    await harborPay(h, expect);
    await withoutRight(h, 'reselling', 'manage-settings', async () => {
      for (const d of h.as('Sam', { subAccount: null }).drivers) {
        forbidden(expect, await call(d, A.ResalePriceSet, { productKey: APP, brandId: brandId(h), price: usd(49), interval: 'month' }), `over ${d.surface}`);
      }
    });
  },
  'account.reselling.price.ac3': async ({ h, expect }) => {
    await harborPay(h, expect);
    refused(expect, await call(owner(h), A.ResalePriceSet, { productKey: APP, brandId: brandId(h), price: money(-1_000_000), interval: 'month' }), 'invalid_input', 'a negative price', 'price.amountMicros');
    refused(expect, await call(owner(h), A.ResalePriceSet, { productKey: APP, brandId: brandId(h), price: money(49_000_000, 'XTS'), interval: 'month' }), 'invalid_input', 'a currency the Brand does not sell in', 'price.currency');
  },
  'account.reselling.price.ac4': async ({ h, expect }) => {
    const message = refused(expect, await call(owner(h), A.ResalePriceSet, { productKey: 'wallet-top-ups', brandId: brandId(h), price: usd(10), interval: 'month' }), 'invalid_input', 'reselling Wallet top-ups', 'productKey');
    mentions(expect, message, ['resold'], 'it cannot be resold');
  },
  'account.reselling.price.ac5': async ({ h, expect }) => {
    await resell(h, expect, 49);
    if ((await offered(h, expect, ACME_ADMIN, 'Acme'))?.subscription?.status !== 'active') await buy(h, expect, ACME_ADMIN, 'Acme');
    await resell(h, expect, 59);
    try {
      const sub = (await offered(h, expect, ACME_ADMIN, 'Acme'))?.subscription;
      expect.equal([sub?.price.amountMicros, sub?.nextPrice?.amountMicros], [49_000_000, 59_000_000], 'Acme pays 49 until its next billing period, then 59');
    } finally {
      await resell(h, expect, 49);
    }
  },
  'account.reselling.price.ac6': async ({ h, expect }) => {
    await resell(h, expect, 49);
    await resell(h, expect, 59);
    const changed = await lastAction(h, 'reselling.price.set');
    await done(expect, owner(h), R.ActivityUndo, { entryId: changed.id }, 'undoing');
    const app = (await done(expect, owner(h), A.ResaleProductsList, {}, 'the products on offer')).products.find((p) => p.key === APP);
    expect.equal(app?.prices.find((p) => p.brandId === brandId(h))?.price.amountMicros, 49_000_000, 'the price is 49 again');
  },
  'account.reselling.subscribe.ac1': async ({ h, expect }) => {
    await resell(h, expect, 49);
    const ours = await ourPrice(h, expect);
    const before = h.fakes.payments.sent.length;
    await buy(h, expect, ACME_ADMIN, 'Acme');
    expect.equal((await offered(h, expect, ACME_ADMIN, 'Acme'))?.subscription?.status, 'active', 'the branded app is on for Acme');
    expect.ok(h.fakes.payments.sent.slice(before).some((c) => c.amountMicros === ours), 'Harbor is charged our price');
    const revenue = await done(expect, owner(h), A.RevenueGet, { month: new Date().toISOString().slice(0, 7) }, "Harbor's revenue");
    expect.ok(revenue.lines.some((l) => l.subAccountId === subId(h, 'Acme') && l.source === 'resale'), "the sale shows in Harbor's revenue");
  },
  'account.reselling.subscribe.ac2': async ({ h, expect }) => {
    await resell(h, expect, 49);
    const ours = await ourPrice(h, expect);
    const before = h.fakes.payments.sent.length;
    await buy(h, expect, CEDAR_ADMIN, 'Cedar', 'failed');
    expect.ok((await offered(h, expect, CEDAR_ADMIN, 'Cedar'))?.subscription?.status !== 'active', 'the branded app stays off');
    expect.ok(!h.fakes.payments.sent.slice(before).some((c) => c.amountMicros === ours), 'and no charge reaches Harbor');
  },
  'account.reselling.subscribe.ac3': async ({ h, expect }) => {
    await resell(h, expect, 49);
    let sub = (await offered(h, expect, ACME_ADMIN, 'Acme'))?.subscription;
    if (sub?.status !== 'active') {
      await buy(h, expect, ACME_ADMIN, 'Acme');
      sub = (await offered(h, expect, ACME_ADMIN, 'Acme'))?.subscription;
    }
    if (!sub) throw new Error('Acme has no subscription to the branded app');
    const account = await harborPay(h, expect);
    const failed = await deliver(h, account, { type: 'payment.failed', data: { paymentId: `pay_${randomUUID()}`, subscriptionId: sub.id, amountMicros: 49_000_000, currency: 'USD', reason: 'card_declined' } });
    expect.ok(failed.ok, `the renewal fails: ${JSON.stringify(failed)}`);
    await attentionMentions(expect, h, ACME_ADMIN, ['payment'], "Acme's Needs attention shows the failed payment with a fix meanwhile", 'Acme');
    const ended = await deliver(h, account, { type: 'subscription.updated', data: { subscriptionId: sub.id, status: 'canceled' } });
    expect.ok(ended.ok, `the retries run out: ${JSON.stringify(ended)}`);
    expect.ok((await offered(h, expect, ACME_ADMIN, 'Acme'))?.subscription?.status === 'ended', 'the product is now off');
  },
  'account.reselling.subscribe.ac4': async ({ h, expect }) => {
    await resell(h, expect, 49);
    const bought = await buy(h, expect, BIRCH_ADMIN, 'Birch');
    const cancelled = await done(expect, rest(h, BIRCH_ADMIN, 'Birch'), A.ResaleCancel, { id: bought.id }, 'they cancel it');
    expect.ok(cancelled.status === 'cancelling' && cancelled.cancelAt !== null, 'it stays on until the period ends, then switches off');
    expect.equal((await offered(h, expect, BIRCH_ADMIN, 'Birch'))?.subscription?.status, 'cancelling', 'it is still on meanwhile');
  },
  'account.reselling.subscribe.ac5': async ({ h, expect }) => {
    await resell(h, expect, 49);
    const before = h.fakes.payments.sent.length;
    forbidden(expect, await call(rest(h, ACME_USER, 'Acme'), A.ResaleSubscribe, { productKey: APP }), "the User role buys it from Acme's billing page");
    expect.equal(h.fakes.payments.sent.length, before, 'nothing is charged');
  },
  'account.reselling.subscribe.ac6': async ({ h, expect }) => {
    await resell(h, expect, 49);
    const before = h.fakes.payments.sent.length;
    const assistant = h.assistant(ACME_ADMIN, { subAccount: 'Acme', spendingLeftMicros: 20_000_000 }).driver('mcp');
    const approvalId = approvalOf(expect, await call(assistant, A.ResaleSubscribe, { productKey: APP }), 'the assistant buys the branded app');
    expect.equal((await done(expect, assistant, R.ApprovalGet, { id: approvalId }, 'polling')).status, 'waiting', 'it waits in the Approvals list');
    expect.equal(h.fakes.payments.sent.length, before, 'no payment is taken');
  },
} satisfies Bindings;
