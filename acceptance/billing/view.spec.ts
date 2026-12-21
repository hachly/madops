// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { AGENCY, BILLING_TOOLS, BL, FREE, STUDIO, billing, freshPeriod, ownerOf, touchAll } from '../_support/billing.ts';
import { ACME_ADMIN, ACME_USER, OWNER } from '../_support/money.ts';
import { call, done, forbidden, mentions, refused } from '../_support/steps.ts';

const SETUP = [...BILLING_TOOLS, 'contacts.create'];

export const uses: BindingFile['uses'] = {
  'billing.plan.view.ac1': SETUP,
  'billing.plan.view.ac2': SETUP,
  'billing.plan.view.ac3': SETUP,
  'billing.plan.view.ac4': SETUP,
  'billing.plan.view.ac5': SETUP,
};

export default {
  'billing.plan.view.ac1': async ({ h, expect }) => {
    await freshPeriod(h, expect, AGENCY);
    await touchAll(h, expect, ['Acme', 'Birch', 'Cedar']);
    const b = await billing(h, expect);
    expect.equal(
      { plan: b.plan?.id, price: b.plan?.price, launchPrice: b.plan?.launchPrice, limit: b.plan?.subAccountLimit, last4: b.card?.last4 },
      { plan: AGENCY, price: { amountMicros: 199_000_000, currency: 'USD' }, launchPrice: { amountMicros: 99_000_000, currency: 'USD' }, limit: null, last4: '4242' },
      'the Agency Plan at 199 USD, 99 USD at the founding price Harbor keeps, for any number of Sub-accounts, and the card by its last four digits',
    );
    expect.ok(b.currentPeriodEnd !== null && Date.parse(b.currentPeriodEnd) > h.clock.now(), "the period's end is shown");
    const e = await done(expect, ownerOf(h), BL.EstimateGet, {}, 'the estimate');
    expect.equal(
      { extras: e.extras.length, extrasTotal: e.extrasTotal.amountMicros, plan: e.planPrice.amountMicros, subtotal: e.subtotal.amountMicros },
      { extras: 0, extrasTotal: 0, plan: 99_000_000, subtotal: 99_000_000 },
      'an estimate of 99 USD (the founding price) before tax, with nothing charged per Sub-account although Acme, Birch and Cedar were active',
    );
    expect.equal(e.total.amountMicros, e.subtotal.amountMicros + e.tax.amountMicros, 'plus tax');
    mentions(expect, e.workings.join(' '), ['99', 'founding'], 'each figure is explained, the founding price too');
  },
  'billing.plan.view.ac2': async ({ h, expect }) => {
    for (const d of h.as(ACME_USER, { subAccount: 'Acme' }).drivers) forbidden(expect, await call(d, BL.BillingGet, {}), `over ${d.surface}`);
  },
  'billing.plan.view.ac3': async ({ h, expect }) => {
    const d = h.as(ACME_ADMIN, { subAccount: 'Acme' }).driver('rest');
    for (const [tool, what] of [[BL.BillingGet, 'billing'], [BL.EstimateGet, 'the estimate'], [BL.InvoicesList, 'invoices']] as const) {
      const outcome = await call(d, tool, {});
      forbidden(expect, outcome, `${what} from Acme`);
      const text = JSON.stringify(outcome).toLowerCase();
      for (const word of ['199', '299', '99 usd', 'launch', 'founding', 'agency', 'invoice number', '4242']) expect.ok(!text.includes(word), `${what}: the refusal says nothing of Harbor's Plan, price or card ("${word}")`);
    }
  },
  'billing.plan.view.ac4': async ({ h, expect }) => {
    await freshPeriod(h, expect, AGENCY);
    const yearAgo = new Date(h.clock.now() - 365 * 24 * 3_600_000).toISOString();
    const message = refused(expect, await call(h.as(OWNER, { subAccount: null }).driver('cli'), BL.EstimateGet, { at: yearAgo }), 'invalid_input', 'the estimate a year ago through the CLI', 'at');
    mentions(expect, message, ['period'], 'the error says Harbor had no billing period then');
  },
  'billing.plan.view.ac5': async ({ h, expect }) => {
    await freshPeriod(h, expect, AGENCY);
    const mine = await billing(h, expect);
    const myEstimate = await done(expect, ownerOf(h), BL.EstimateGet, {}, "the Owner's estimate");
    const assistant = h.assistant(OWNER, { subAccount: null }).driver('mcp');
    const its = await done(expect, assistant, BL.BillingGet, {}, 'the assistant reads billing');
    const itsEstimate = await done(expect, assistant, BL.EstimateGet, {}, 'the assistant reads the estimate');
    expect.equal(
      { plan: its.plan?.id, end: its.currentPeriodEnd, total: itsEstimate.total, active: itsEstimate.active },
      { plan: mine.plan?.id, end: mine.currentPeriodEnd, total: myEstimate.total, active: myEstimate.active },
      'the same Plan, period and estimate the Owner sees',
    );
  },
  'billing.plan.view.ac6': async ({ h, expect }) => {
    const { plans } = await done(expect, ownerOf(h, 'Juniper'), BL.PlansList, {}, 'the Plans on offer');
    const shown = plans
      .map((p) => ({ id: p.id, price: p.price.amountMicros, launch: p.launchPrice?.amountMicros ?? null, limit: p.subAccountLimit, trial: p.trialDays, limits: p.limits }))
      .sort((a, b) => a.price - b.price);
    const none = { contacts: null, activeWorkflows: null, sites: null, calendars: null };
    expect.equal(
      shown,
      [
        { id: FREE, price: 0, launch: null, limit: 1, trial: 0, limits: { contacts: 1000, activeWorkflows: 5, sites: 1, calendars: 1 } },
        { id: STUDIO, price: 59_000_000, launch: 19_000_000, limit: 4, trial: 14, limits: none },
        { id: AGENCY, price: 199_000_000, launch: 99_000_000, limit: null, trial: 14, limits: none },
      ],
      'Free for 1 Sub-account (1,000 Contacts, 5 active workflows, 1 Site, 1 Calendar) with no trial, Studio at 59 USD (19 USD at its founding price) for up to 4 and Agency at 199 USD (99 USD at its founding price) for any number, both with a 14-day trial, and no Plan not on offer',
    );
  },
} satisfies Bindings;
