// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readFileSync } from 'node:fs';
import path from 'node:path';
import { workspaceRoot } from '@mados/db';
import { fakeProvider, type PaymentProvider } from '@mados/payments';
import { newId } from '@mados/shared';
import { bridged, bridgeMethods, type BridgeHandler } from '../rust-server.ts';
import { ownBusinessOf } from './payments.ts';
import { defineHarnessModule, type ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export const INVITED_PLAN = { id: 'invited', name: 'Invited', priceMicros: 0, currency: 'USD', subAccountLimit: null, trialDays: 0, code: 'harness-invited-plan' };

const CARD = 'fake_pm_visa_4242';

const PROVIDER_METHODS = ['connect', 'countries', 'onboardingLink', 'charge', 'refund', 'saveCard', 'startCardSetup', 'confirmCardSetup', 'currencies', 'profile', 'tax', 'recordTax', 'reverseTax', 'checkTaxId', 'payout', 'findCharge', 'cancelCharge', 'detachCard', 'findRefund', 'listProducts'] as const;
const OPTIONAL_METHODS = ['offered', 'countries', 'onboardingLink', 'wallets', 'profile', 'tax', 'recordTax', 'reverseTax', 'checkTaxId', 'payout', 'findCharge', 'cancelCharge', 'detachCard', 'findRefund', 'subscriptions', 'listProducts'] as const;

const FIELDS_LOOK = `<style>
:root{color-scheme:light dark}
body{margin:0;padding:4px;font:14px/1.5 "Inter Variable",Inter,ui-sans-serif,system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;color:#333;background:transparent}
label{display:block;margin:0 0 6px;font-size:13px;font-weight:500;color:#333}
input{width:100%;box-sizing:border-box;height:40px;padding:0 12px;font:inherit;color:#333;background:#fff;border:1px solid #d6d6d6;border-radius:8px;box-shadow:0 1px 2px rgba(16,24,40,.05);outline:none}
input::placeholder{color:#626262}
input:focus{border-color:#4f6390;box-shadow:0 0 0 4px rgba(79,99,144,.18)}
.row{display:flex;gap:12px;margin-top:16px}.row>div{flex:1}
@media (prefers-color-scheme:dark){body,label{color:#ebebeb}input{color:#ebebeb;background:#171717;border-color:#484848}input::placeholder{color:#9a9a9a}input:focus{border-color:#9db0d3;box-shadow:0 0 0 4px rgba(157,176,211,.3)}}
</style>`;

function lookedFields(url: string | undefined): string | undefined {
  const prefix = 'data:text/html;base64,';
  if (url === undefined || !url.startsWith(prefix)) return url;
  const page = Buffer.from(url.slice(prefix.length), 'base64').toString('utf8').replace(/<style>[\s\S]*?<\/style>/, FIELDS_LOOK);
  return prefix + Buffer.from(page).toString('base64');
}

function shapeOf(p: PaymentProvider): Record<string, unknown> {
  const reach = p as unknown as Record<string, unknown>;
  return {
    id: p.id,
    title: p.title,
    methods: p.methods,
    ...(p.offered ? { offered: p.offered() } : {}),
    ...(p.needsCountry === undefined ? {} : { needsCountry: p.needsCountry }),
    ...(p.chargeKeepsCard === undefined ? {} : { chargeKeepsCard: p.chargeKeepsCard }),
    offers: OPTIONAL_METHODS.filter((m) => reach[m] !== undefined),
    checkoutOffers: [],
    cardFieldsUrl: lookedFields(p.cardFields({ providerAccountId: '{providerAccountId}', setupId: '{setupId}' }).url),
    signingSecret: p.signingSecret(null),
    ...(p.wallets ? { wallets: p.wallets() } : {}),
  };
}

interface Shown {
  status: string;
  cancelAt: string | null;
  card: unknown;
}

export default defineHarnessModule({
  name: 'billing',
  after: ['records', 'account'],
  compose({ pools, now, fakes, options, rust }) {
    const provider = options.relay?.ownPayments ? ownBusinessOf(fakes, pools.migrator) : fakeProvider(fakes.payments);
    const shipped = JSON.parse(readFileSync(path.join(workspaceRoot(), 'packages', 'modules', 'billing', 'plans.json'), 'utf8')) as { plans: unknown[] };
    const settings = { MADOS_BILLING_PLANS: JSON.stringify({ ...shipped, plans: [...shipped.plans, INVITED_PLAN] }) };
    const off = options.billing?.off === true;
    const from = 'Billing <billing@billing.mados.example>';
    const add = (route: string, handler: BridgeHandler) => rust.bridge(route, handler);
    add('fakes/billing/setup', bridged(() => ({ off, from, settings, provider: shapeOf(provider) })));
    const reach = provider as unknown as Record<string, unknown>;
    bridgeMethods(add, 'fakes/payment-providers/billing', provider, PROVIDER_METHODS.filter((m) => typeof reach[m] === 'function'));
    const { migrator } = pools;

    let queue: Promise<unknown> = Promise.resolve();
    const oneAtATime = <T>(make: () => Promise<T>): Promise<T> => {
      const next = queue.then(make, make);
      queue = next.catch(() => undefined);
      return next;
    };

    const harbor = async (): Promise<string> => {
      const { rows } = await migrator.query<{ id: string }>("SELECT id::text FROM accounts WHERE name = 'Harbor'");
      const id = rows[0]?.id;
      if (!id) throw new Error('the seed has no Harbor Account');
      return id;
    };

    const onAPlan = async ({ call }: ObjectMakerContext): Promise<Shown> => {
      const shown = (await call('billing.get', {})) as unknown as Shown;
      if (shown.status !== 'none' && shown.status !== 'ended') return shown;
      await call('billing.subscription.start', { planId: 'agency', paymentMethodToken: CARD });
      return (await call('billing.get', {})) as unknown as Shown;
    };

    const ended = async (accountId: string): Promise<void> => {
      const { rowCount } = await migrator.query(
        `UPDATE billing.accounts SET status = 'ended', cancel_at = NULL, past_due_since = NULL, suspends_at = NULL, due_at = NULL, version = version + 1
          WHERE account_id = $1 AND status IN ('trialing', 'active', 'past_due')`,
        [accountId],
      );
      if (rowCount) await migrator.query("UPDATE accounts SET suspended_at = $2, suspended_for = 'ended' WHERE id = $1", [accountId, new Date(now())]);
    };

    const openInvoice = async (context: ObjectMakerContext): Promise<string> => {
      const shown = (await context.call('billing.get', {})) as unknown as Shown;
      if (shown.card === null) await context.call('billing.payment-methods.set', { token: CARD });
      const accountId = await harbor();
      const { rows } = await migrator.query<{ n: number; details: unknown; prefix: string }>(
        'UPDATE billing.accounts SET next_number = next_number + 1 WHERE account_id = $1 RETURNING next_number - 1 AS n, details, invoice_prefix AS prefix',
        [accountId],
      );
      const row = rows[0];
      if (!row) throw new Error('Harbor has no billing row');
      const at = new Date(now());
      const id = newId();
      const amount = { amountMicros: 5_000_000, currency: 'USD' };
      await migrator.query(
        `INSERT INTO billing.invoices (account_id, id, number, kind, status, period_start, period_end, issued_at, lines, currency,
                                       subtotal_micros, tax_micros, total_micros, billed_to, attempts, first_failed_at)
         VALUES ($1, $2, $3, 'last', 'open', $4, $5, $5, $6, 'USD', $7, 0, $7, $8, $9, $5)`,
        [
          accountId,
          id,
          `${row.prefix}-${String(row.n).padStart(4, '0')}`,
          new Date(at.getTime() - 30 * 86_400_000),
          at,
          JSON.stringify([{ kind: 'extra', description: 'An extra active Sub-account', amount, subAccountId: null, usage: null }]),
          amount.amountMicros,
          JSON.stringify(row.details),
          JSON.stringify([{ at: at.toISOString(), outcome: 'declined', reason: 'Your card was declined.' }]),
        ],
      );
      return id;
    };

    return {
      tools: moduleTools('billing'),
      exampleFills: {
        'partners.update': async () => {
          await migrator.query(
            `INSERT INTO partners.partners (account_id, code, plan_id, terms, status)
             SELECT $1, 'harbor-partner', id, terms, 'active' FROM partners.plans WHERE name = 'Standard Affiliate'
             ON CONFLICT (account_id) DO NOTHING`,
            [await harbor()],
          );
          return {};
        },
      },
      makers: {
        'billing.subscription:setup': (context) =>
          oneAtATime(async () => {
            const accountId = await harbor();
            if (context.tool === 'billing.subscription.start') {
              await ended(accountId);
              return accountId;
            }
            const shown = await onAPlan(context);
            if (shown.cancelAt !== null) await migrator.query('UPDATE billing.accounts SET cancel_at = NULL, version = version + 1 WHERE account_id = $1', [accountId]);
            return accountId;
          }),
        'billing.plan:setup': (context) =>
          oneAtATime(async () => {
            const accountId = await harbor();
            await onAPlan(context);
            await migrator.query("UPDATE billing.accounts SET plan_id = 'studio', version = version + 1 WHERE account_id = $1 AND plan_id <> 'studio'", [accountId]);
            return accountId;
          }),
        'billing.invoices:invoice': (context) => oneAtATime(() => openInvoice(context)),
      },
    };
  },
});
