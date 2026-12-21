// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { workspaceRoot } from '@mados/db';
import { textSegments } from '@mados/shared';
import { Wallet, defaultConfig, type PriceLine } from '@mados/wallet';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { FakeProviderError, boot, type Harness, type Outcome } from '../src/index.ts';
import { AGENCY, CARD_1881, CARD_4242, DAY, FREE, STUDIO, declineNext, passTo, suspend, withHarness } from './attack-billing.ts';
import { ACME_MAIN, MINUTE, later, poll, readyToText } from './attack-bulk-send.ts';
import { established } from './attack-phone.ts';

type Who = 'Harbor' | 'Juniper' | 'Kestrel';
const OWNER_OF: Record<Who, string> = { Harbor: 'Owner of Harbor', Juniper: 'Owner of Juniper', Kestrel: 'Owner of Kestrel' };

const { plans: shippedPlans } = JSON.parse(readFileSync(path.join(workspaceRoot(), 'packages', 'modules', 'billing', 'plans.json'), 'utf8')) as {
  plans: { id: string; founding?: { throughPlace: number; priceMicros: number }[] }[];
};
const STUDIO_PRICE = 59_000_000;
const STUDIO_LAUNCH = 19_000_000;
const LAST = shippedPlans.find((plan) => plan.id === STUDIO)?.founding?.at(-1) ?? { throughPlace: 0, priceMicros: 0 };
const STUDIO_LAST = LAST.priceMicros;
const AGENCY_LAUNCH = 99_000_000;

interface Money {
  amountMicros: number;
  currency: string;
}
interface PlanOut {
  id: string;
  price: Money;
  launchPrice: Money | null;
}
interface BillingOut {
  status: string;
  suspended: boolean;
  plan: PlanOut | null;
  card: { last4: string } | null;
  trialUsed: boolean;
  trialEndsAt: string | null;
  currentPeriodEnd: string | null;
  openInvoiceId: string | null;
  pastDueSince: string | null;
  suspendsAt: string | null;
  credit: Money;
}
interface InvoiceOut {
  id: string;
  number: string;
  status: string;
  lines: { kind: string; amount: Money }[];
  subtotal: Money;
  total: Money;
  attempts: { outcome: string }[];
  paymentId: string | null;
}

const said = (outcome: Outcome): string => (outcome.ok ? 'ok' : `${outcome.error.code}: ${outcome.error.message}`);
function ok<T>(outcome: Outcome, what: string): T {
  if (!outcome.ok) throw new Error(`${what}: ${said(outcome)}`);
  return outcome.data as T;
}

const act = (h: Harness, who: Who, tool: string, input: unknown, operationId?: string): Promise<Outcome> =>
  h.as(OWNER_OF[who], { subAccount: null }).driver('rest').call(tool, input, operationId === undefined ? {} : { operationId });

const billingOf = async (h: Harness, who: Who): Promise<BillingOut> => ok<BillingOut>(await act(h, who, 'billing.get', {}), `reading ${who}'s billing`);
const invoicesOf = async (h: Harness, who: Who): Promise<InvoiceOut[]> => ok<{ invoices: InvoiceOut[] }>(await act(h, who, 'billing.invoices.list', { limit: 200 }), `listing ${who}'s invoices`).invoices;
const planLine = (invoice: InvoiceOut | undefined): number | null => invoice?.lines.find((l) => l.kind === 'plan')?.amount.amountMicros ?? null;

const chargesOf = (h: Harness, who: Who, mark: number) => h.fakes.payments.sent.slice(mark).filter((c) => c.customer === h.world.account(who).id);

async function matched(h: Harness, who: Who, mark: number): Promise<{ charged: number; invoice: string | null; status: string | null; total: number | null }[]> {
  const invoices = await invoicesOf(h, who);
  return chargesOf(h, who, mark).map((c) => {
    const paid = invoices.find((i) => i.paymentId === c.id);
    return { charged: c.amountMicros, invoice: paid?.number ?? null, status: paid?.status ?? null, total: paid?.total.amountMicros ?? null };
  });
}

async function offer(h: Harness, planId = STUDIO): Promise<{ taken: number; held: Record<string, { place: number; left: boolean }> }> {
  const { rows } = await h.pools.migrator.query<{ taken: number }>('SELECT taken FROM billing.founding_offers WHERE plan_id = $1', [planId]);
  const taken = await h.pools.migrator.query<{ account_id: string; place: number; left: boolean }>('SELECT account_id::text, place, left_at IS NOT NULL AS left FROM billing.founding_places WHERE plan_id = $1', [planId]);
  const names = new Map((['Harbor', 'Juniper', 'Kestrel'] as const).map((w) => [h.world.account(w).id, w]));
  const held: Record<string, { place: number; left: boolean }> = {};
  for (const r of taken.rows) held[names.get(r.account_id) ?? r.account_id] = { place: r.place, left: r.left };
  return { taken: rows[0]?.taken ?? 0, held };
}

async function placesTaken(h: Harness, n: number): Promise<void> {
  await h.pools.migrator.query('INSERT INTO billing.founding_offers (plan_id, taken) VALUES ($1, $2) ON CONFLICT (plan_id) DO UPDATE SET taken = excluded.taken', [STUDIO, n]);
}

async function trialUsed(h: Harness, ...who: Who[]): Promise<void> {
  await h.pools.migrator.query('UPDATE billing.accounts SET trial_used = true WHERE account_id = ANY ($1::uuid[])', [who.map((w) => h.world.account(w).id)]);
}

async function passPeriodOf(h: Harness, who: Who): Promise<BillingOut> {
  const b = await billingOf(h, who);
  const end = b.status === 'trialing' ? b.trialEndsAt : b.currentPeriodEnd;
  if (end === null) throw new Error(`${who} has no period to pass: ${JSON.stringify(b)}`);
  await passTo(h, Date.parse(end) + 1_000);
  return billingOf(h, who);
}

async function pastDueOnStudio(h: Harness, who: Who): Promise<InvoiceOut> {
  ok(await act(h, who, 'billing.subscription.start', { planId: STUDIO }), `${who} starts the Studio trial`);
  const active = await passPeriodOf(h, who);
  if (active.status !== 'active' || active.plan?.launchPrice?.amountMicros !== STUDIO_LAUNCH) throw new Error(`${who} is not on Studio at its founding price: ${JSON.stringify(active)}`);
  declineNext(h);
  const due = await passPeriodOf(h, who);
  const open = (await invoicesOf(h, who)).find((i) => i.id === due.openInvoiceId);
  if (due.status !== 'past_due' || !open || open.status !== 'open') throw new Error(`${who}'s renewal left it ${JSON.stringify(due)}`);
  return open;
}

function declineOnly(h: Harness, nth: number): () => void {
  const payments = h.fakes.payments;
  const real = payments.charge.bind(payments);
  let seen = 0;
  payments.charge = (c) => {
    seen += 1;
    if (seen === nth) return Promise.reject(new FakeProviderError({ code: 'card_declined', message: 'Your card was declined: insufficient funds.' }));
    return real(c);
  };
  return () => {
    payments.charge = real;
  };
}

describe("Studio's last founding places", () => {
  it('three Accounts starting Studio paid at once with two places left: two take them and pay the last founding price, the third 59 USD, and no place is given past them', async () => {
    await withHarness(async (h) => {
      const all: Who[] = ['Harbor', 'Juniper', 'Kestrel'];
      await placesTaken(h, LAST.throughPlace - 2);
      await trialUsed(h, ...all);
      const mark = h.fakes.payments.sent.length;
      const outs = await Promise.all(all.map((w) => act(h, w, 'billing.subscription.start', { planId: STUDIO })));
      const now = await offer(h);
      const seen: Record<string, unknown> = {};
      for (const w of all) {
        const b = await billingOf(h, w);
        const holds = now.held[w]?.left === false;
        const start = (await invoicesOf(h, w)).find((i) => i.lines.some((l) => l.kind === 'plan'));
        const listed = ok<{ plans: PlanOut[] }>(await act(h, w, 'billing.plans.list', {}), `${w} lists the Plans`).plans;
        seen[w] = {
          holds,
          started: `${b.status} ${b.plan?.id ?? 'none'}`,
          planLine: planLine(start),
          shown: b.plan?.launchPrice?.amountMicros ?? null,
          listed: listed.filter((p) => p.id !== FREE).map((p) => [p.id, p.launchPrice?.amountMicros ?? null]),
          charges: await matched(h, w, mark),
        };
      }
      const holders = all.filter((w) => now.held[w]?.left === false);
      expect({ outs: outs.map(said), taken: now.taken, places: Object.values(now.held).map((p) => p.place).sort((a, b) => a - b), holders: holders.length }).toEqual({
        outs: ['ok', 'ok', 'ok'],
        taken: LAST.throughPlace,
        places: [LAST.throughPlace - 1, LAST.throughPlace],
        holders: 2,
      });
      for (const w of all) {
        const s = seen[w] as { holds: boolean; charges: { total: number | null }[] };
        const total = s.charges[0]?.total ?? null;
        expect(s, w).toEqual({
          holds: s.holds,
          started: 'active studio',
          planLine: s.holds ? STUDIO_LAST : STUDIO_PRICE,
          shown: s.holds ? STUDIO_LAST : null,
          listed: s.holds ? [['studio', STUDIO_LAST], ['agency', AGENCY_LAUNCH]] : [['studio', null], ['agency', AGENCY_LAUNCH]],
          charges: [{ charged: total, invoice: expect.any(String) as unknown, status: 'paid', total }],
        });
      }
    });
  }, 5 * 60_000);

  it('a paid start and a trial start of Studio at once with one place left: one takes it, and each pays by it at start, at the trial end and at the renewal after', async () => {
    await withHarness(async (h) => {
      await placesTaken(h, LAST.throughPlace - 1);
      await trialUsed(h, 'Harbor');
      const mark = h.fakes.payments.sent.length;
      const outs = await Promise.all([act(h, 'Harbor', 'billing.subscription.start', { planId: STUDIO }), act(h, 'Kestrel', 'billing.subscription.start', { planId: STUDIO })]);
      const at = await offer(h);
      const harborHolds = at.held['Harbor']?.left === false;
      const kestrelHolds = at.held['Kestrel']?.left === false;
      await passTo(h, h.clock.now() + 32 * DAY);
      const harbor = (await invoicesOf(h, 'Harbor')).filter((i) => planLine(i) !== null).map(planLine).reverse();
      const kestrel = (await invoicesOf(h, 'Kestrel')).filter((i) => planLine(i) !== null).map(planLine).reverse();
      const allCharges = [...(await matched(h, 'Harbor', mark)), ...(await matched(h, 'Kestrel', mark))];
      expect({ outs: outs.map(said), taken: (await offer(h)).taken, holders: [harborHolds, kestrelHolds].filter(Boolean).length }).toEqual({ outs: ['ok', 'ok'], taken: LAST.throughPlace, holders: 1 });
      expect({ harbor, kestrel }).toEqual({
        harbor: harborHolds ? [STUDIO_LAST, STUDIO_LAST] : [STUDIO_PRICE, STUDIO_PRICE],
        kestrel: kestrelHolds ? [STUDIO_LAST] : [STUDIO_PRICE],
      });
      expect(allCharges.filter((c) => c.status !== 'paid' || c.charged !== c.total), JSON.stringify(allCharges)).toEqual([]);
    });
  }, 5 * 60_000);

  it("regression: a charge at Studio's last place the provider does not answer holds the place while another Account starts, and its retry with the same operation id is charged what its invoice says", async () => {
    await withHarness(async (h) => {
      await placesTaken(h, LAST.throughPlace - 1);
      await trialUsed(h, 'Harbor', 'Juniper');
      const mark = h.fakes.payments.sent.length;
      const operationId = randomUUID();
      const payments = h.fakes.payments;
      const charge = payments.charge.bind(payments);
      const requests: Parameters<typeof charge>[0][] = [];
      payments.charge = (request) => {
        if (request.customer === h.world.account('Harbor').id) requests.push({ ...request });
        return charge(request);
      };
      h.fakes.payments.behaveNext('timeout-until-settled');
      const first = await act(h, 'Harbor', 'billing.subscription.start', { planId: STUDIO }, operationId);
      const afterFirst = await offer(h);
      const juniper = await act(h, 'Juniper', 'billing.subscription.start', { planId: STUDIO });
      h.fakes.payments.settleUnknown();
      const again = await act(h, 'Harbor', 'billing.subscription.start', { planId: STUDIO }, operationId);
      expect(requests.length).toBeGreaterThan(1);
      for (const request of requests.slice(1)) expect(request).toEqual(requests[0]);
      const b = await billingOf(h, 'Harbor');
      const start = (await invoicesOf(h, 'Harbor')).find((i) => planLine(i) !== null);
      const charges = await matched(h, 'Harbor', mark);
      expect({ first: first.ok ? 'ok' : first.error.code, placeAfterFirst: afterFirst.held['Harbor'] ?? null, juniper: said(juniper), juniperPlace: (await offer(h)).held['Juniper'] ?? null }).toEqual({
        first: 'operation_in_progress',
        placeAfterFirst: { place: LAST.throughPlace, left: false },
        juniper: 'ok',
        juniperPlace: null,
      });
      expect({ again: said(again), plan: b.plan?.id, invoice: start?.status, charges: charges.map((c) => ({ charged: c.charged, total: c.total })) }).toEqual({
        again: 'ok',
        plan: STUDIO,
        invoice: 'paid',
        charges: [{ charged: start?.total.amountMicros, total: start?.total.amountMicros }],
      });
    });
  }, 5 * 60_000);

  it('a delayed start waits for settlement, then receipts the original card without another charge', async () => {
    await withHarness(async (h) => {
      await trialUsed(h, 'Harbor');
      const original = (await billingOf(h, 'Harbor')).card;
      expect(original?.last4).toBe('4242');
      const start = () => act(h, 'Harbor', 'billing.subscription.start', { planId: STUDIO });
      const mark = h.fakes.payments.sent.length;
      h.fakes.payments.behaveNext('timeout-until-settled');
      const first = await start();
      expect(first.ok ? 'ok' : first.error.code).toBe('operation_in_progress');
      ok(await act(h, 'Harbor', 'billing.payment-methods.set', { token: CARD_1881 }), 'Harbor replaces its card before the provider answers');
      await passTo(h, h.clock.now() + 2 * DAY);

      const charge = h.fakes.payments.charge.bind(h.fakes.payments);
      let newRequests = 0;
      h.fakes.payments.charge = (request) => {
        if (request.customer === h.world.account('Harbor').id) newRequests++;
        return charge(request);
      };
      const processing = await start();
      expect(processing.ok ? 'ok' : processing.error.code).toBe('operation_in_progress');
      expect((await invoicesOf(h, 'Harbor')).filter((i) => i.status === 'paid')).toHaveLength(0);
      h.fakes.payments.settleUnknown();
      ok(await start(), 'start after the original payment settles');
      const invoice = (await invoicesOf(h, 'Harbor')).find((i) => i.status === 'paid');
      expect(invoice).toBeDefined();
      const detail = ok<{ paidWith: { last4: string } | null }>(await act(h, 'Harbor', 'billing.invoices.get', { id: invoice?.id }), 'reading the receipt');
      expect({ newRequests, charged: chargesOf(h, 'Harbor', mark).length, receiptCard: detail.paidWith?.last4, currentCard: (await billingOf(h, 'Harbor')).card?.last4 })
        .toEqual({ newRequests: 0, charged: 1, receiptCard: '4242', currentCard: '1881' });
    });
  }, 5 * 60_000);
});

describe('losing a founding place', () => {
  it('a past-due move from Studio to Free leaves the place for good: the renewal stays owed at 19 USD, and paid, Studio starts again at 59 USD', async () => {
    await withHarness(async (h) => {
      const open = await pastDueOnStudio(h, 'Juniper');
      const before = await offer(h);
      ok(await act(h, 'Juniper', 'billing.plan.change', { planId: FREE }), 'Juniper moves to Free while past due');
      const onFree = await offer(h);
      const mark = h.fakes.payments.sent.length;
      ok(await act(h, 'Juniper', 'billing.invoices.pay', { id: open.id }), 'Juniper pays the Studio renewal');
      const restarted = await act(h, 'Juniper', 'billing.subscription.start', { planId: STUDIO });
      const start = (await invoicesOf(h, 'Juniper')).find((i) => i.id !== open.id && planLine(i) !== null && i.status === 'paid' && chargesOf(h, 'Juniper', mark).some((c) => c.id === i.paymentId));
      expect({
        heldBefore: before.held['Juniper']?.left,
        leftOnFree: onFree.held['Juniper']?.left,
        renewal: planLine(open),
        restarted: said(restarted),
        restartPlanLine: planLine(start),
        shown: (await billingOf(h, 'Juniper')).plan?.launchPrice ?? null,
        takenAfter: (await offer(h)).taken,
        charges: (await matched(h, 'Juniper', mark)).map((c) => [c.charged === c.total, c.status, c.invoice === open.number ? 'renewal' : 'start']),
      }).toEqual({
        heldBefore: false,
        leftOnFree: true,
        renewal: STUDIO_LAUNCH,
        restarted: 'ok',
        restartPlanLine: STUDIO_PRICE,
        shown: null,
        takenAfter: before.taken,
        charges: [
          [true, 'paid', 'renewal'],
          [true, 'paid', 'start'],
        ],
      });
    });
  }, 5 * 60_000);

  it("a past-due move from Studio to Agency keeps Studio's place and takes Agency's place 1: the Studio renewal is voided and never charged, Agency starts at 99 USD, charged once", async () => {
    await withHarness(async (h) => {
      const open = await pastDueOnStudio(h, 'Juniper');
      const mark = h.fakes.payments.sent.length;
      const moved = await act(h, 'Juniper', 'billing.plan.change', { planId: AGENCY });
      const b = await billingOf(h, 'Juniper');
      const invoices = await invoicesOf(h, 'Juniper');
      const charges = await matched(h, 'Juniper', mark);
      const paid = invoices.find((i) => i.paymentId === chargesOf(h, 'Juniper', mark)[0]?.id);
      expect({
        moved: said(moved),
        now: `${b.status} ${b.plan?.id ?? 'none'}`,
        places: { studio: (await offer(h)).held['Juniper'], agency: (await offer(h, AGENCY)).held['Juniper'] },
        renewal: invoices.find((i) => i.id === open.id)?.status,
        agencyPlanLine: planLine(paid),
        charges: charges.map((c) => [c.charged === c.total, c.status]),
        renewalCharged: chargesOf(h, 'Juniper', mark).some((c) => c.amountMicros === open.total.amountMicros),
      }).toEqual({
        moved: 'ok',
        now: 'active agency',
        places: { studio: { place: 1, left: false }, agency: { place: 1, left: false } },
        renewal: 'void',
        agencyPlanLine: AGENCY_LAUNCH,
        charges: [[true, 'paid']],
        renewalCharged: false,
      });
    });
  }, 5 * 60_000);

  it('a move from Studio to Free and back in good standing leaves the place: Studio again is 59 USD, less the credit the move down left', async () => {
    await withHarness(async (h) => {
      ok(await act(h, 'Juniper', 'billing.subscription.start', { planId: STUDIO }), 'Juniper starts the Studio trial');
      await passPeriodOf(h, 'Juniper');
      await passTo(h, h.clock.now() + 10 * DAY);
      const down = ok<{ proration: { credited: Money | null } }>(await act(h, 'Juniper', 'billing.plan.change', { planId: FREE }), 'Juniper moves to Free');
      const credit = (await billingOf(h, 'Juniper')).credit.amountMicros;
      const mark = h.fakes.payments.sent.length;
      const up = ok<{ invoice: InvoiceOut | null }>(await act(h, 'Juniper', 'billing.plan.change', { planId: STUDIO }), 'Juniper moves back to Studio');
      const lines = up.invoice?.lines.map((l) => [l.kind, l.amount.amountMicros]) ?? [];
      expect({
        credited: down.proration.credited?.amountMicros === credit && credit > 0 && credit < STUDIO_LAUNCH,
        place: (await offer(h)).held['Juniper']?.left,
        lines,
        charges: (await matched(h, 'Juniper', mark)).map((c) => [c.charged === c.total, c.status]),
        subtotal: up.invoice?.subtotal.amountMicros,
      }).toEqual({
        credited: true,
        place: true,
        lines: [
          ['plan', STUDIO_PRICE],
          ['credit', -credit],
        ],
        charges: [[true, 'paid']],
        subtotal: STUDIO_PRICE - credit,
      });
    });
  }, 5 * 60_000);
});

describe('from Free to a paid Plan', () => {
  it('needs a card that the provider and its bank take: with none, a declined one or a failed bank check nothing starts or is charged; a bank check answers its page, and the same card again starts the trial', async () => {
    await withHarness(async (h) => {
      ok(await act(h, 'Juniper', 'billing.subscription.start', { planId: FREE }), 'Juniper starts Free');
      await h.pools.migrator.query('UPDATE billing.accounts SET card = NULL, card_ref = NULL WHERE account_id = $1', [h.world.account('Juniper').id]);
      const mark = h.fakes.payments.sent.length;
      const state = async () => {
        const b = await billingOf(h, 'Juniper');
        return `${b.status} ${b.plan?.id ?? 'none'} card:${b.card?.last4 ?? 'none'}`;
      };
      const tries: Record<string, unknown> = {};
      for (const [what, input] of [
        ['no card', {}],
        ['a declined card', { paymentMethodToken: 'tok_fake_declined' }],
        ["a card whose bank's check fails", { paymentMethodToken: 'tok_fake_3ds_fails' }],
      ] as const) {
        const out = await act(h, 'Juniper', 'billing.plan.change', { planId: STUDIO, ...input });
        tries[what] = { refused: out.ok ? 'ok' : `${out.error.code} at ${out.error.fields?.map((f) => f.path).join(',') ?? ''}`, now: await state() };
      }
      const checked = ok<{ check?: { url: string }; billing: BillingOut }>(await act(h, 'Juniper', 'billing.plan.change', { planId: STUDIO, paymentMethodToken: 'tok_fake_3ds' }), 'a card whose bank asks for its check');
      tries['the bank asks for its check'] = { check: typeof checked.check?.url === 'string', now: await state() };
      const passed = ok<{ billing: BillingOut }>(await act(h, 'Juniper', 'billing.plan.change', { planId: STUDIO, paymentMethodToken: 'tok_fake_3ds' }), 'the same card once the check passed');
      tries['the check passed'] = { now: await state(), trial: passed.billing.trialEndsAt !== null };
      expect({ tries, charges: chargesOf(h, 'Juniper', mark).length }).toEqual({
        tries: {
          'no card': { refused: 'invalid_input at paymentMethodToken', now: 'active free card:none' },
          'a declined card': { refused: 'invalid_input at paymentMethodToken', now: 'active free card:none' },
          "a card whose bank's check fails": { refused: 'invalid_input at paymentMethodToken', now: 'active free card:none' },
          'the bank asks for its check': { check: true, now: 'active free card:none' },
          'the check passed': { now: 'trialing studio card:3184', trial: true },
        },
        charges: 0,
      });
    });
  }, 5 * 60_000);

  it('runs the trial once per Account: Free, a Studio trial, Free again, then Studio is charged at once; a card on file whose charge needs its bank check is a decline that starts nothing', async () => {
    await withHarness(async (h) => {
      ok(await act(h, 'Juniper', 'billing.subscription.start', { planId: FREE }), 'Juniper starts Free');
      for (let i = 0; i < 2; i++) ok(await act(h, 'Juniper', 'billing.payment-methods.set', { token: 'tok_fake_3ds' }), 'saving a card with a bank check');
      const trial = ok<{ billing: BillingOut; invoice: InvoiceOut | null }>(await act(h, 'Juniper', 'billing.plan.change', { planId: STUDIO }), 'Juniper starts the Studio trial');
      ok(await act(h, 'Juniper', 'billing.plan.change', { planId: FREE }), 'Juniper moves back to Free during the trial');
      const mark = h.fakes.payments.sent.length;
      const checkNeeded = await act(h, 'Juniper', 'billing.plan.change', { planId: STUDIO });
      const onFree = await billingOf(h, 'Juniper');
      ok(await act(h, 'Juniper', 'billing.payment-methods.set', { token: CARD_4242 }), 'Juniper adds a card with no check');
      const paid = ok<{ billing: BillingOut; invoice: InvoiceOut | null }>(await act(h, 'Juniper', 'billing.plan.change', { planId: STUDIO }), 'Juniper moves to Studio again');
      expect({
        trial: [trial.billing.status, trial.invoice],
        checkNeeded: checkNeeded.ok ? 'ok' : checkNeeded.error.message.includes('Your bank asks you to confirm payments on this card') ? 'declined: confirm with the bank' : said(checkNeeded),
        onFree: `${onFree.status} ${onFree.plan?.id ?? 'none'}`,
        again: [paid.billing.status, paid.billing.trialEndsAt, paid.invoice?.status, planLine(paid.invoice ?? undefined)],
        charges: (await matched(h, 'Juniper', mark)).map((c) => [c.charged === c.total, c.status]),
      }).toEqual({
        trial: ['trialing', null],
        checkNeeded: 'declined: confirm with the bank',
        onFree: 'active free',
        again: ['active', null, 'paid', STUDIO_LAUNCH],
        charges: [[true, 'paid']],
      });
    });
  }, 5 * 60_000);
});

describe('past due on Free', () => {
  it('a past-due move to Free voids nothing: the renewal stays open and is retried, the suspension date stands, a paid Plan and a cancel are refused until it is paid, and then each is charged once', async () => {
    await withHarness(async (h) => {
      const open = await pastDueOnStudio(h, 'Juniper');
      const due = await billingOf(h, 'Juniper');
      ok(await act(h, 'Juniper', 'billing.plan.change', { planId: FREE }), 'Juniper moves to Free while past due');
      const onFree = await billingOf(h, 'Juniper');
      const mark = h.fakes.payments.sent.length;
      declineNext(h);
      await passTo(h, Date.parse(due.pastDueSince ?? '') + DAY + MINUTE);
      const retried = (await invoicesOf(h, 'Juniper')).find((i) => i.id === open.id);
      const refusals = {
        change: await act(h, 'Juniper', 'billing.plan.change', { planId: STUDIO }),
        start: await act(h, 'Juniper', 'billing.subscription.start', { planId: AGENCY }),
        cancel: await act(h, 'Juniper', 'billing.subscription.cancel', {}),
      };
      for (const days of [3, 5]) {
        declineNext(h);
        await passTo(h, Date.parse(due.pastDueSince ?? '') + days * DAY + MINUTE);
      }
      await passTo(h, Date.parse(due.suspendsAt ?? '') + MINUTE);
      h.fakes.payments.failNext({ code: 'card_declined', message: 'unused' }, 0);
      const suspended = await billingOf(h, 'Juniper');
      const declined = chargesOf(h, 'Juniper', mark).length;
      const paidMark = h.fakes.payments.sent.length;
      ok(await act(h, 'Juniper', 'billing.invoices.pay', { id: open.id }), 'Juniper pays the renewal');
      const paidUp = await billingOf(h, 'Juniper');
      const started = await act(h, 'Juniper', 'billing.plan.change', { planId: STUDIO });
      expect({
        onFree: [onFree.status, onFree.plan?.id, onFree.openInvoiceId === open.id, onFree.pastDueSince === due.pastDueSince, onFree.suspendsAt === due.suspendsAt],
        retried: [retried?.status, (retried?.attempts.length ?? 0) > open.attempts.length],
        refusals: Object.fromEntries(Object.entries(refusals).map(([k, v]) => [k, v.ok ? 'ok' : v.error.code])),
        suspended: [suspended.status, suspended.plan?.id, suspended.suspended],
        declined,
        paidUp: [paidUp.status, paidUp.plan?.id, paidUp.suspended, paidUp.openInvoiceId],
        started: said(started),
        charges: (await matched(h, 'Juniper', paidMark)).map((c) => [c.charged === c.total, c.status, c.invoice === open.number ? 'renewal' : 'start']),
        renewal: (await invoicesOf(h, 'Juniper')).find((i) => i.id === open.id)?.status,
      }).toEqual({
        onFree: ['past_due', FREE, true, true, true],
        retried: ['open', true],
        refusals: { change: 'invalid_input', start: 'invalid_input', cancel: 'invalid_input' },
        suspended: ['past_due', FREE, true],
        declined: 0,
        paidUp: ['active', FREE, false, null],
        started: 'ok',
        charges: [
          [true, 'paid', 'renewal'],
          [true, 'paid', 'start'],
        ],
        renewal: 'paid',
      });
    });
  }, 5 * 60_000);
});

describe('starting a Plan again with an invoice still open', () => {
  it("regression: a start declined for the new Plan keeps the old invoice paid, and the retry charges it only once", async () => {
    await withHarness(async (h) => {
      const unpaid = await suspend(h);
      ok(await act(h, 'Harbor', 'billing.subscription.cancel', {}), 'the Owner cancels');
      await passTo(h, Date.parse((await billingOf(h, 'Harbor')).currentPeriodEnd ?? '') + 1_000);
      const ended = await billingOf(h, 'Harbor');
      const old = (await invoicesOf(h, 'Harbor')).find((i) => i.id === unpaid);
      if (ended.status !== 'ended' || old?.status !== 'open') throw new Error(`Harbor's Plan has not ended with the invoice open: ${JSON.stringify({ ended, old })}`);
      const mark = h.fakes.payments.sent.length;
      const restore = declineOnly(h, 2);
      let first: Outcome;
      try {
        first = await act(h, 'Harbor', 'billing.subscription.start', { planId: AGENCY });
      } finally {
        restore();
      }
      const tookFirst = chargesOf(h, 'Harbor', mark).length;
      const afterFirst = (await invoicesOf(h, 'Harbor')).find((i) => i.id === unpaid);
      const again = await act(h, 'Harbor', 'billing.subscription.start', { planId: AGENCY });
      const oldNow = (await invoicesOf(h, 'Harbor')).find((i) => i.id === unpaid);
      const charges = (await matched(h, 'Harbor', mark)).map((c) => ({ charged: c.charged, paid: c.invoice === old.number ? 'the old invoice' : c.invoice === null ? 'no invoice' : `invoice ${c.invoice}` }));
      const seen = JSON.stringify({ first: said(first), tookFirst, afterFirst: afterFirst?.status, again: said(again), oldTotal: old.total.amountMicros, oldNow: oldNow?.status, charges });
      expect(
        {
          firstAsTaken: afterFirst?.status === 'paid' ? tookFirst === 1 : tookFirst === 0,
          chargesPayingNothing: charges.filter((c) => c.paid === 'no invoice'),
          oldChargedAtMostOnce: charges.filter((c) => c.paid === 'the old invoice' || (c.paid === 'no invoice' && c.charged === old.total.amountMicros)).length <= 1,
        },
        seen,
      ).toEqual({ firstAsTaken: true, chargesPayingNothing: [], oldChargedAtMostOnce: true });
    });
  }, 5 * 60_000);
});

const JPEG = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), Buffer.alloc(2_000, 7), Buffer.from([0xff, 0xd9])]);

const TEXTS: Record<string, PriceLine> = {
  'sms.out': { price: 9_500n, cost: 6_000n, provider: 'carrier' },
  'sms.in': { price: 9_500n, cost: 6_000n, provider: 'carrier' },
  'mms.out': { price: 23_000n, cost: 15_000n, provider: 'carrier' },
  'mms.in': { price: 21_500n, cost: 15_000n, provider: 'carrier' },
};

describe('a text at 9,500 millionths of a dollar a segment', () => {
  let h: Harness;
  let number = '';
  beforeAll(async () => {
    h = await established(await boot({ template: await acceptanceTemplate(), engine: true }));
    await readyToText(h);
    const accounts = ok<{ channelAccounts: { id: string; address: string | null }[] }>(await h.as('Owner of Harbor', { subAccount: 'Acme' }).driver('rest').call('channel-accounts.list', {}), 'listing Channel accounts');
    number = accounts.channelAccounts.find((a) => a.address === ACME_MAIN)?.id ?? '';
  }, 10 * MINUTE);
  afterAll(async () => {
    await h?.close();
  });

  const sam = () => h.as('Sam', { subAccount: 'Acme' }).driver('rest');
  const usage = async () =>
    ok<{ usage: { id: string; item: string; units: number; outcome: string; charge: Money | null }[] }>(
      await h.as('Owner of Harbor', { subAccount: null }).driver('rest').call('wallet.usage.list', { subAccountId: h.world.subAccount('Acme').id, limit: 200 }),
      "reading Acme's usage",
    ).usage;
  let phones = 0;

  async function linesOf(act: () => Promise<void>): Promise<{ item: string; units: number; charge: number }[]> {
    const before = new Set((await usage()).map((l) => l.id));
    await act();
    await poll(async () => {
      await h.engine?.settle();
      return (await usage()).some((l) => !before.has(l.id) && l.outcome === 'settled') ? true : null;
    }, 'a settled line in the Wallet', 60_000).catch(() => undefined);
    await later(h, 10 * MINUTE);
    return (await usage()).filter((l) => !before.has(l.id)).map((l) => ({ item: l.item, units: l.units, charge: l.charge?.amountMicros ?? Number.NaN }));
  }

  it("a text of one and of two segments is charged 9,500 a segment, an MMS 23,000 and a text received 9,500; the send's estimate and phone.sms.estimate say the same", async () => {
    const spends = h.registry.get('conversations.send')?.spends;
    const estimate = (input: Record<string, unknown>) => (spends ? spends.estimate(input).amountMicros : null);
    const phone = `+1312555${String(7000 + ++phones).padStart(4, '0')}`;
    const contact = ok<{ id: string }>(await h.as('Owner of Harbor', { subAccount: 'Acme' }).driver('rest').call('contacts.create', { firstName: 'Ada Price', phone }), 'adding a Contact');
    let conversationId = '';
    const greeting = 'Hello from Acme.';
    let footer = '';
    const firstLines = await linesOf(async () => {
      footer = ok<{ footer: string | null }>(await sam().call('phone.sms.estimate', { body: greeting, contactId: contact.id, channelAccountId: number }), 'estimating the first text').footer ?? '';
      conversationId = ok<{ conversationId: string }>(await sam().call('conversations.send', { contactId: contact.id, channel: 'sms', channelAccountId: number, body: greeting }), 'a first text').conversationId;
    });
    const firstSent = h.fakes.sms.sent.filter((m) => m.to === phone).at(-1)?.body ?? '';
    const { HARNESS_PRICES } = await import('../src/modules/wallet.ts');
    const harnessFirst = { charged: firstLines, segments: textSegments(firstSent).segments, harnessSegmentPrice: Number(HARNESS_PRICES['sms.out']?.price ?? -1), estimate: estimate({ channel: 'sms', body: greeting }), footer: footer !== '' };
    const wallet = new Wallet(h.pools.migrator, defaultConfig());
    await wallet.publishPrices(2, new Date('2000-01-02T00:00:00Z'), TEXTS);
    await new Promise((resolve) => setTimeout(resolve, 2_000));
    await h.engine?.settle();
    const one = 'Your order is ready.';
    const two = 'Your order is ready to collect at the front desk today. '.repeat(4).slice(0, 200);
    const send = (body: string) => async () => {
      ok(await sam().call('conversations.send', { conversationId, channel: 'sms', body }), 'sending a text');
    };
    const sent1 = await linesOf(send(one));
    const sent2 = await linesOf(send(two));
    const mms = await linesOf(async () => {
      const file = ok<{ id: string; blocked: boolean }>(
        await sam().call('conversations.attachments.upload', { conversationId, fileName: 'order.jpg', contentType: 'image/jpeg', contentBase64: JPEG.toString('base64'), channel: 'mms' }),
        'uploading a picture',
      );
      ok(await sam().call('conversations.send', { conversationId, channel: 'mms', body: one, attachmentIds: [file.id] }), 'sending an MMS');
    });
    const received = await linesOf(async () => {
      const out = await h.fakes.sms.receive({ from: phone, to: ACME_MAIN, body: 'Thanks, see you at 3.' });
      if (out.status >= 300) throw new Error(`the inbound text was refused: ${out.status}`);
    });
    const smsEstimate = async (body: string) => ok<{ segments: number; cost: Money }>(await sam().call('phone.sms.estimate', { body }), 'phone.sms.estimate');
    const firstText = harnessFirst.charged.filter((l) => l.item === 'sms.out');
    expect(firstText.length === 1 && firstText.every((l) => l.units === harnessFirst.segments && l.charge === l.units * harnessFirst.harnessSegmentPrice), JSON.stringify(harnessFirst)).toBe(true);
    expect({
      segments: [textSegments(one).segments, textSegments(two).segments],
      sent1,
      sent2,
      mms,
      received,
      estimates: [estimate({ channel: 'sms', body: one }), estimate({ channel: 'sms', body: two }), estimate({ channel: 'mms', body: one, attachmentIds: ['x'] })],
      smsEstimate: [(await smsEstimate(one)).cost.amountMicros, (await smsEstimate(two)).cost.amountMicros],
    }).toEqual({
      segments: [1, 2],
      sent1: [{ item: 'sms.out', units: 1, charge: 9_500 }],
      sent2: [{ item: 'sms.out', units: 2, charge: 19_000 }],
      mms: [{ item: 'mms.out', units: 1, charge: 23_000 }],
      received: [{ item: 'sms.in', units: 1, charge: 9_500 }],
      estimates: [9_500, 19_000, 23_000],
      smsEstimate: [9_500, 19_000],
    });
  }, 10 * MINUTE);
});
