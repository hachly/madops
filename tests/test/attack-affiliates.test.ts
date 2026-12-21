// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, it, type TestContext } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { boot, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';

let h: Harness;
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const SALE_TOOLS = ['affiliate-programs.create', 'affiliates.create', 'affiliates.get', 'affiliates.sales.add', 'affiliates.commissions.list'];
const PAYOUT_TOOLS = [...SALE_TOOLS, 'affiliate-payouts.create', 'affiliate-payouts.record', 'payments.payouts.create'];

const payoutsReady = (): boolean => Array.isArray((h.fakes as unknown as Record<string, Record<string, unknown> | undefined>)['payments']?.['payouts']);

const FROM_PAYMENTS = true;

function needs(ctx: TestContext, ...tools: string[]): void {
  const missing = tools.filter((tool) => !h.registry.get(tool));
  if (missing.length) ctx.skip(`not built yet: ${missing.join(', ')}`);
  if (tools.includes('affiliate-payouts.create') && !payoutsReady()) ctx.skip("not built yet: the fake payment provider's payouts (acceptance/_support/fakes-payouts.ts)");
}

const run = (name: string) => attackCheck('affiliates.ts', name, { h, expect: acceptanceExpect });

describe('commissions follow the payments', () => {
  it("the provider's payment event replayed makes one commission, and a refund reverses it once", async (ctx) => {
    if (!FROM_PAYMENTS) ctx.skip("not built yet: commissions from Payments' events");
    needs(ctx, 'affiliate-programs.create', 'affiliates.create', 'affiliates.referrals.record', 'affiliates.commissions.list', 'payments.refunds.create');
    await run('replayed payment and refund events count once');
  }, 300_000);

  it("a payment from a customer one affiliate referred, with another affiliate's coupon, earns one commission", async (ctx) => {
    if (!FROM_PAYMENTS) ctx.skip("not built yet: commissions from Payments' events");
    needs(ctx, 'affiliate-programs.create', 'affiliates.create', 'affiliates.referrals.record', 'affiliates.commissions.list', 'payments.coupons.create', 'payments.checkouts.complete');
    await run("a payment through one affiliate's referral and another's coupon earns once");
  }, 300_000);

  it("a visitor's referral naming an existing customer's email credits nobody", async (ctx) => {
    needs(ctx, 'affiliate-programs.create', 'affiliates.create', 'affiliates.referrals.record', 'affiliates.commissions.list');
    await run("an existing customer's email typed through a link steals nothing");
  }, 300_000);

  it('sales added at once past a rate step earn the rates they would one after another', async (ctx) => {
    needs(ctx, ...SALE_TOOLS);
    await run('sales at once past a rate step earn the rates in order');
  }, 300_000);

  it('a recruiting chain never loops, even under racing changes', async (ctx) => {
    needs(ctx, 'affiliate-programs.create', 'affiliates.create', 'affiliates.update', 'affiliates.get');
    await run('a recruiting chain never loops through oneself');
  }, 300_000);
});

describe('a commission is paid once', () => {
  it('concurrent payouts of one affiliate pay each commission once', async (ctx) => {
    needs(ctx, ...PAYOUT_TOOLS);
    await run('concurrent payouts pay each commission once');
  }, 300_000);

  it('a payout and a payment recorded as made outside never both take a commission', async (ctx) => {
    needs(ctx, ...PAYOUT_TOOLS);
    await run('a payout and a recorded payment never both take a commission');
  }, 300_000);

  it('a failed payout returns its commissions once, and the retry pays once', async (ctx) => {
    needs(ctx, ...PAYOUT_TOOLS);
    await run('a failed payout then a retry pays once');
  }, 300_000);

  it('a payout of unknown outcome is never paid again, under a new operation id or after it is known', async (ctx) => {
    needs(ctx, ...PAYOUT_TOOLS);
    await run('a payout of unknown outcome is never paid again');
  }, 300_000);

  it('two payments recorded as made outside, at once, take each commission once', async (ctx) => {
    needs(ctx, ...SALE_TOOLS, 'affiliate-payouts.record');
    await run('two recorded payments at once take each commission once');
  }, 300_000);

  it('a recorded payment never covers more than is owed', async (ctx) => {
    needs(ctx, ...PAYOUT_TOOLS);
    await run('a recorded payment never covers more than is owed');
  }, 300_000);

  it('no sale or payment of zero or less makes money', async (ctx) => {
    needs(ctx, ...SALE_TOOLS);
    await run('no sale or payment of zero or less');
  }, 300_000);
});

describe('refunds net against commissions once', () => {
  it('regression: a refund netted before a payout is taken off again at the next payout', async (ctx) => {
    needs(ctx, ...PAYOUT_TOOLS, 'affiliates.referrals.record', 'payments.refunds.create');
    await run('a refund netted before a payout is not taken off the next one');
  }, 480_000);

  it('regression: a refund after a commission was already clawed back once is never taken back', async (ctx) => {
    needs(ctx, ...PAYOUT_TOOLS, 'affiliates.referrals.record', 'payments.refunds.create');
    await run('each refund after a payout is taken back once');
  }, 480_000);

  it('regression: a full refund while its payout waits on the provider is never taken back', async (ctx) => {
    needs(ctx, ...PAYOUT_TOOLS, 'affiliates.referrals.record', 'payments.refunds.create');
    await run('a full refund while its payout waits comes off the next payout');
  }, 480_000);
});

describe('isolation', () => {
  it("Birch reaches none of Acme's programs, affiliates, commissions or payouts, each answered as missing", async (ctx) => {
    needs(ctx, ...SALE_TOOLS, 'affiliate-programs.get', 'affiliate-programs.update', 'affiliates.update', 'affiliates.remove');
    await run("another Sub-account sees Acme's affiliates as missing");
  }, 300_000);

  it('a Member who is an affiliate reads only their own record, referrals, commissions and payouts', async (ctx) => {
    needs(ctx, ...PAYOUT_TOOLS, 'affiliates.portal.get', 'affiliates.portal.referrals');
    await run('a Member reads only their own affiliate figures');
  }, 300_000);
});
