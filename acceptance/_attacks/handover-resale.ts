// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import * as A from '../contracts/account.ts';
import { brandId, handOver, harborPay } from '../_support/account.ts';
import { deliver, usd } from '../_support/money.ts';
import { BIRCH_ADMIN, KESTREL_OWNER, OWNER, P, account, as, hookUrl } from '../_support/platform.ts';
import { call, done } from '../_support/steps.ts';

function staff(h: Harness) {
  const d = h.staffOperator().drivers[0];
  if (!d) throw new Error('the staff Operator has no driver');
  return d;
}

async function resoldApp(h: Harness, expect: Expect): Promise<string> {
  const name = `team sync ${randomUUID().slice(0, 6)}`;
  const made = await done(expect, account(h, OWNER), P.DeveloperAppCreate, { name, redirectUris: ['https://apps.example/callback'], scopes: ['calendars.view'], uninstallUrl: hookUrl(h, `${name}-uninstall`) }, `Harbor registering '${name}'`);
  const id = made.developerApp.id;
  await done(expect, account(h, OWNER), P.ListingSubmit, { developerAppId: id, description: 'Syncs your team.', screenshots: ['https://apps.example/team-sync.png'], price: { kind: 'free' }, supportContact: { email: 'help@apps.example' } }, 'submitting it');
  await done(expect, staff(h), P.ListingReview, { developerAppId: id, decision: 'approve' }, 'our Operator approving it');
  await done(expect, account(h, OWNER), P.ResaleSet, { developerAppId: id, brandId: brandId(h), price: usd(10), interval: 'month' }, 'Harbor reselling it');
  return id;
}

async function buy(h: Harness, expect: Expect, productKey: string, paymentAccountId: string): Promise<string> {
  const bought = await done(expect, as(h, BIRCH_ADMIN, 'Birch'), A.ResaleSubscribe, { productKey }, `Birch's Admin buying ${productKey}`);
  const paid = await deliver(h, paymentAccountId, { type: 'payment.succeeded', data: { paymentId: `pay_${randomUUID()}`, checkoutId: bought.checkoutId, amountMicros: bought.price.amountMicros, currency: bought.price.currency } });
  expect.ok(paid.ok, `the payment is taken: ${JSON.stringify(paid)}`);
  await h.engine?.settle();
  return bought.id;
}

async function subscriptions(h: Harness, ids: readonly string[]): Promise<{ id: string; status: string; account_id: string }[]> {
  const { rows } = await h.pools.migrator.query<{ id: string; status: string; account_id: string }>('SELECT id, status, account_id FROM resale_subscriptions WHERE id = ANY ($1::uuid[]) ORDER BY id', [[...ids]]);
  return rows;
}

const checks: AttackChecks = {
  'accepting a handover uninstalls the resold Apps and ends every resold subscription in the old Account': async ({ h, expect }) => {
    const paymentAccountId = await harborPay(h, expect);
    const appId = await resoldApp(h, expect);
    await done(expect, account(h, OWNER), A.ResalePriceSet, { productKey: 'reputation-ai', brandId: brandId(h), price: usd(49), interval: 'month' }, 'Harbor reselling the branded app');
    const appSub = await buy(h, expect, `app:${appId}`, paymentAccountId);
    const otherSub = await buy(h, expect, 'reputation-ai', paymentAccountId);
    const installed = await done(expect, as(h, BIRCH_ADMIN, 'Birch'), P.AppInstall, { developerAppId: appId }, "Birch's Admin installing the app");
    if (!installed.app) throw new Error('the install made no App');
    const before = await subscriptions(h, [appSub, otherSub]);
    expect.equal(before.map((s) => s.status), ['active', 'active'], `Birch holds both resold products before: ${JSON.stringify(before)}`);
    const harbor = before[0]?.account_id;

    await handOver(h, expect, 'Birch', 'Harbor', 'Kestrel');
    await h.engine?.settle();

    const after = await subscriptions(h, [appSub, otherSub]);
    expect.equal(after.map((s) => [s.status, s.account_id === harbor]), [['ended', true], ['ended', true]], `both resold subscriptions end in Harbor: ${JSON.stringify(after)}`);
    const app = await call(as(h, KESTREL_OWNER, 'Birch'), P.AppGet, { id: installed.app.id });
    const status = app.ok ? (app.data as { status: string }).status : app.error.code;
    expect.equal(status, 'uninstalled', `the app Harbor resold shows uninstalled in Birch under Kestrel: ${JSON.stringify(app).slice(0, 300)}`);
  },
};

export default checks;
