// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { AGENCY, BILLING_TOOLS, BL, STUDIO, aboutCents, addsUp, billing, chargesSince, declineNextCharge, freshPeriod, intoPeriod, invoices, linesOf, makeClients, onPlan, ownerOf, passPeriod } from '../_support/billing.ts';
import { OWNER, withoutRight } from '../_support/money.ts';
import { R, approvalOf, call, done, forbidden, loggedBy, mentions, refused } from '../_support/steps.ts';
import { INVITED_PLAN } from '../../tests/src/modules/billing.ts';
import * as A from '../contracts/account.ts';

const SETUP = [...BILLING_TOOLS, 'clients.create', 'clients.delete', 'clients.list'];

export const uses: BindingFile['uses'] = {
  'billing.plan.change.ac1': SETUP,
  'billing.plan.change.ac2': SETUP,
  'billing.plan.change.ac3': SETUP,
  'billing.plan.change.ac4': SETUP,
  'billing.plan.change.ac5': SETUP,
  'billing.plan.change.ac6': SETUP,
  'billing.plan.change.ac7': [...SETUP, 'approvals.get'],
  'billing.plan.change.ac8': SETUP,
};

const DIFFERENCE = 80_000_000;

function leftNow(b: { currentPeriodStart: string | null; currentPeriodEnd: string | null }, now: number): number {
  const start = Date.parse(b.currentPeriodStart ?? '');
  const end = Date.parse(b.currentPeriodEnd ?? '');
  return (end - now) / (end - start);
}

export default {
  'billing.plan.change.ac1': async ({ h, expect }) => {
    await onPlan(h, expect, STUDIO);
    const b = await intoPeriod(h, expect, 10);
    const mark = h.fakes.payments.sent.length;
    const expected = Math.round((DIFFERENCE * leftNow(b, h.clock.now())) / 10_000) * 10_000;
    const out = await done(expect, ownerOf(h), BL.PlanChange, { planId: AGENCY }, 'the Owner moves to the Agency Plan');
    expect.equal([out.billing.plan?.id, out.billing.currentPeriodEnd], [AGENCY, b.currentPeriodEnd], 'Harbor is on the Agency Plan at once, in the same period');
    aboutCents(expect, out.proration.charged?.amountMicros ?? -1, expected, '80 USD times the share of the period left');
    const inv = out.invoice;
    expect.ok(inv !== null && inv.status === 'paid', 'a paid invoice');
    if (!inv) return;
    expect.equal(inv.lines.map((l) => l.kind), ['proration'], 'shows the proration');
    aboutCents(expect, linesOf(inv, 'proration')[0]?.amount.amountMicros ?? -1, expected, 'the proration line');
    addsUp(expect, inv, 'the proration invoice');
    expect.equal(chargesSince(h, mark).map((c) => c.amountMicros), [inv.total.amountMicros], 'the card is charged it plus tax, once');
    await loggedBy(h, expect, out.billing.subscriptionId ?? '', OWNER, 'the move');
  },
  'billing.plan.change.ac2': async ({ h, expect }) => {
    await freshPeriod(h, expect, AGENCY);
    const b = await intoPeriod(h, expect, 20);
    const refunds = h.fakes.payments.refunds.length;
    const mark = h.fakes.payments.sent.length;
    const expected = Math.round((DIFFERENCE * leftNow(b, h.clock.now())) / 10_000) * 10_000;
    const out = await done(expect, ownerOf(h), BL.PlanChange, { planId: STUDIO }, 'the Owner moves to the Studio Plan');
    expect.equal([out.billing.plan?.id, out.proration.charged, out.invoice], [STUDIO, null, null], 'the move applies at once, with nothing charged');
    aboutCents(expect, out.proration.credited?.amountMicros ?? -1, expected, 'the credit for the rest of the period');
    aboutCents(expect, out.billing.credit.amountMicros, expected, 'held for the next invoice');
    expect.equal([h.fakes.payments.refunds.length, chargesSince(h, mark).length], [refunds, 0], 'nothing is refunded to the card');
    await passPeriod(h, expect);
    const [inv] = await invoices(h, expect);
    if (!inv) throw new Error('no invoice at the period end');
    expect.equal(linesOf(inv, 'plan').map((l) => l.amount.amountMicros), [19_000_000], 'the next invoice charges 19 USD, Studio at its founding price');
    const applied = Math.min(expected, 19_000_000);
    aboutCents(expect, -(linesOf(inv, 'credit')[0]?.amount.amountMicros ?? 0), applied, 'less the credit');
    addsUp(expect, inv, 'the next invoice');
    expect.equal(chargesSince(h, mark).map((c) => c.amountMicros), inv.total.amountMicros > 0 ? [inv.total.amountMicros] : [], 'plus tax');
    aboutCents(expect, (await billing(h, expect)).credit.amountMicros, expected - applied, 'and any credit left over is kept, never refunded');
    expect.equal(h.fakes.payments.refunds.length, refunds, 'and still nothing refunded');
  },
  'billing.plan.change.ac3': async ({ h, expect }) => {
    await onPlan(h, expect, STUDIO);
    const mark = h.fakes.payments.sent.length;
    declineNextCharge(h);
    const message = refused(expect, await call(ownerOf(h), BL.PlanChange, { planId: AGENCY }), 'invalid_input', 'the move with a declined card');
    mentions(expect, message, ['declined'], 'they see the decline reason');
    expect.equal((await billing(h, expect)).plan?.id, STUDIO, 'Harbor stays on the Studio Plan');
    expect.equal(chargesSince(h, mark).length, 0, 'nothing is charged');
  },
  'billing.plan.change.ac4': async ({ h, expect }) => {
    await onPlan(h, expect, AGENCY);
    const made = await makeClients(h, expect, 2, `Extra ${Date.now()}`);
    if (made.length !== 2) throw new Error('no fourth and fifth Sub-accounts');
    try {
      const message = refused(expect, await call(ownerOf(h), BL.PlanChange, { planId: STUDIO }), 'invalid_input', 'the move to the Studio Plan with 5 open', 'planId');
      expect.ok(/pause or delete 1 Sub-account\b/i.test(message), `the error says to pause or delete 1 Sub-account first: ${message}`);
      expect.equal((await billing(h, expect)).plan?.id, AGENCY, 'the Plan is unchanged');
    } finally {
      for (const m of made) await done(expect, ownerOf(h), A.ClientsDelete, { id: m.id, confirmName: m.name }, `deleting ${m.name}`);
    }
  },
  'billing.plan.change.ac5': async ({ h, expect }) => {
    await onPlan(h, expect, STUDIO);
    const [fourth] = await makeClients(h, expect, 1, `Fourth ${Date.now()}`);
    if (!fourth) throw new Error('no fourth Sub-account');
    try {
      const name = `Fifth ${Date.now()}`;
      const message = refused(expect, await call(ownerOf(h), A.ClientsCreate, { name, timeZone: 'America/New_York' }), 'invalid_input', 'creating a fifth Sub-account');
      mentions(expect, message, ['4', 'upgrade', 'Agency', 'any number'], 'the error names the limit of 4 and says to upgrade to the Agency Plan for any number of Sub-accounts');
      const found = await done(expect, ownerOf(h), A.ClientsList, { q: name }, 'looking for it');
      expect.equal(found.clients.length, 0, 'no Sub-account is created');
    } finally {
      await done(expect, ownerOf(h), A.ClientsDelete, { id: fourth.id, confirmName: fourth.name }, 'deleting the fourth');
    }
  },
  'billing.plan.change.ac6': async ({ h, expect }) => {
    await onPlan(h, expect, STUDIO);
    const mark = h.fakes.payments.sent.length;
    await withoutRight(h, 'billing', 'edit', async () => {
      for (const d of h.as('Sam', { subAccount: null }).drivers) forbidden(expect, await call(d, BL.PlanChange, { planId: AGENCY }), `over ${d.surface}`);
    });
    expect.equal((await billing(h, expect)).plan?.id, STUDIO, 'the Plan is unchanged');
    expect.equal(chargesSince(h, mark).length, 0, 'nothing is charged');
  },
  'billing.plan.change.ac7': async ({ h, expect }) => {
    await onPlan(h, expect, STUDIO);
    const mark = h.fakes.payments.sent.length;
    const assistant = h.assistant(OWNER, { subAccount: null }).driver('mcp');
    const approvalId = approvalOf(expect, await call(assistant, BL.PlanChange, { planId: AGENCY }), 'the assistant moves Harbor to the Agency Plan');
    expect.equal((await done(expect, assistant, R.ApprovalGet, { id: approvalId }, 'polling')).status, 'waiting', 'it waits in the Approvals list');
    expect.equal((await billing(h, expect)).plan?.id, STUDIO, 'Harbor stays on the Studio Plan');
    expect.equal(chargesSince(h, mark).length, 0, 'nothing is charged');
  },
  'billing.plan.change.ac8': async ({ h, expect }) => {
    const juniper = ownerOf(h, 'Juniper');
    const listed = async (account: 'Harbor' | 'Juniper') => (await done(expect, ownerOf(h, account), BL.PlansList, {}, `the Plans on offer to ${account}`)).plans.map((p) => p.id);
    expect.ok(!(await listed('Juniper')).includes(INVITED_PLAN.id), 'the free Plan is not listed to Juniper');
    const mark = h.fakes.payments.sent.length;
    const before = await billing(h, expect, juniper);
    if (before.status === 'none' || before.status === 'ended') await done(expect, juniper, BL.SubscriptionStart, { planId: INVITED_PLAN.id, code: INVITED_PLAN.code }, 'Juniper starts the free Plan with its code');
    else await done(expect, juniper, BL.PlanChange, { planId: INVITED_PLAN.id, code: INVITED_PLAN.code }, 'Juniper changes to the free Plan with its code');
    const b = await billing(h, expect, juniper);
    expect.equal([b.plan?.id, b.plan?.price.amountMicros, b.suspended], [INVITED_PLAN.id, 0, false], 'Juniper is on the free Plan');
    const issued = (await invoices(h, expect, juniper)).length;
    await passPeriod(h, expect, juniper);
    const after = await billing(h, expect, juniper);
    expect.equal([after.status, after.plan?.id, after.suspended], ['active', INVITED_PLAN.id, false], 'a period on, still on the free Plan');
    expect.equal((await invoices(h, expect, juniper)).length, issued, 'no invoice is issued for it');
    expect.equal(chargesSince(h, mark, 'Juniper').filter((c) => c.amountMicros > 0).length, 0, 'and its card is charged nothing');
    const made = 'no-such-plan-here';
    const without = await call(ownerOf(h), BL.PlanChange, { planId: INVITED_PLAN.id });
    const missing = await call(ownerOf(h), BL.PlanChange, { planId: made });
    const said = (o: typeof without, id: string) => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message.split(id).join('<id>')}`);
    expect.equal(said(without, INVITED_PLAN.id), said(missing, made), "Harbor's Owner naming the free Plan without its code is answered as for a Plan that does not exist");
    expect.ok(!without.ok && without.error.code === 'invalid_input', 'refused');
    expect.ok(!(await listed('Harbor')).includes(INVITED_PLAN.id), 'and the free Plan is not listed to Harbor');
  },
} satisfies Bindings;
