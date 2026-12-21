// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { Page } from '@playwright/test';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness } from '../src/index.ts';
import { ok, rest } from './attack-account.ts';
import { deliver } from './attack-payments.ts';

const WAIT = 30_000;

let h: Harness;
let brand: { id: string; host: string };
beforeAll(async () => {
  h = await boot({ engine: true });
  brand = h.world.brand('Harbor Digital');
}, 180_000);
afterAll(async () => {
  await h?.close();
});

async function plansPage(): Promise<Page> {
  const page = await (await h.browser()).page({ as: 'Owner of Harbor', subAccount: null });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/agency/plans');
  await page.getByTestId('agency-plans').waitFor({ state: 'visible', timeout: WAIT });
  return page;
}

it('asks to connect Stripe, then to choose it on the Brand, then lets New plan through', async () => {
  const agency = rest(h);

  let page = await plansPage();
  try {
    const notice = page.getByTestId('plans-payments-needed');
    await notice.waitFor({ state: 'visible', timeout: WAIT });
    expect(await notice.innerText()).toContain('Connect Stripe to sell plans');
    expect(await page.getByTestId('plans-payments-first').getAttribute('href')).toContain('/agency/settings/payment-accounts');
    expect(await page.getByTestId('plan-create-open').isDisabled(), 'New plan waits').toBe(true);
    expect(await page.getByTestId('plan-create-empty').count(), 'the empty state offers no New plan').toBe(0);
  } finally {
    await page.context().close();
  }

  const account = ok<{ account: { id: string } }>(await agency.call('payments.accounts.connect', { provider: 'fake' }), 'connect the account').account.id;
  ok(await deliver(h, account, { type: 'account.updated', data: { ready: true, requirements: [], lossesCarriedBy: 'provider' } }), 'confirm the account');
  page = await plansPage();
  try {
    const notice = page.getByTestId('plans-payments-needed');
    await notice.waitFor({ state: 'visible', timeout: WAIT });
    expect(await notice.innerText()).toContain('Choose how your Brand takes payments');
    expect(await page.getByTestId('plans-payments-first').getAttribute('href')).toContain('/agency/settings/brands');
    expect(await page.getByTestId('plan-create-open').isDisabled(), 'New plan still waits').toBe(true);
  } finally {
    await page.context().close();
  }

  ok(await agency.call('brands.payment-account.set', { brandId: brand.id, paymentAccountId: account }), 'the Brand sells through it');
  page = await plansPage();
  try {
    await page.getByTestId('plan-create-open').waitFor({ state: 'visible', timeout: WAIT });
    await expect.poll(() => page.getByTestId('plan-create-open').isEnabled(), { timeout: WAIT }).toBe(true);
    expect(await page.getByTestId('plans-payments-needed').count(), 'no notice').toBe(0);
    expect(await page.getByTestId('plan-create-open').isEnabled(), 'New plan is open').toBe(true);
  } finally {
    await page.context().close();
  }
}, 4 * 60_000);

it('tells a buyer on a plan link that is not available so in plain words', async () => {
  const page = await (await h.browser()).page({ host: brand.host });
  try {
    await page.goto('https://' + brand.host + '/plans/' + randomUUID());
    const gone = page.getByTestId('plan-link-gone');
    await gone.waitFor({ state: 'visible', timeout: WAIT });
    const frame = page.getByTestId('plan-checkout');
    expect(await frame.innerText()).toContain("This plan isn't available");
    expect(await gone.innerText()).toBe('Ask whoever sent it for a new link');
  } finally {
    await page.context().close();
  }
}, 120_000);
