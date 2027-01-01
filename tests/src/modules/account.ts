// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomUUID } from 'node:crypto';
import { FAKE_SECRET } from '@mados/payments';
import { createModuleSwitches, createPlanPrincipals } from '@mados/account';
import type { Harness } from '../boot.ts';
import { defineHarnessModule, type ExampleFill, type ObjectMakerContext } from './define.ts';
import { withPeriodEnd } from '../fakes.ts';
import { moduleTools } from '../rust-tools.ts';

export const SETUP_TOKEN = 'harness-setup-token-for-tests-only-0123456789abcdef';

interface Assigned {
  id: string;
  paymentAccountId: string;
  price: { amountMicros: number; currency: string };
}

const RESOLD = 'reputation-ai';

export async function offerFromKestrel(h: Harness, to: { email: string } | { toAccountId: string }): Promise<string> {
  const kestrel = h.as('Owner of Kestrel', { subAccount: null }).driver('rest');
  const client = await kestrel.call('clients.create', { name: `Offered ${randomUUID().slice(0, 8)}`, timeZone: 'UTC' });
  if (!client.ok) throw new Error(`Kestrel's Owner could not make a Sub-account to offer: ${JSON.stringify(client.error)}`);
  const offer = await kestrel.call('handovers.start', { subAccountId: (client.data as { id: string }).id, ...to });
  if (!offer.ok) throw new Error(`Kestrel's Owner could not offer a Sub-account: ${JSON.stringify(offer.error)}`);
  return (offer.data as { id: string }).id;
}

export default defineHarnessModule({
  name: 'account',
  after: ['records', 'brands'],
  compose({ pools, fakes, harness, now }) {
    const { migrator } = pools;
    const tag = () => randomUUID().slice(0, 8);

    let queue: Promise<unknown> = Promise.resolve();
    const oneAtATime = <T>(make: () => Promise<T>): Promise<T> => {
      const next = queue.then(make, make);
      queue = next.catch(() => undefined);
      return next;
    };

    const providerEvent = async (paymentAccountId: string, type: string, data: Record<string, unknown>): Promise<void> => {
      const payload = JSON.stringify({ id: `evt_${randomUUID()}`, ...(await withPeriodEnd(migrator, fakes.payments.subscriptions, now(), { type, data })) });
      const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
      const answer = await fakes.webhook('fake', () => ({
        body: JSON.stringify({ provider: 'fake', paymentAccountId, payload, signature }),
        headers: { 'content-type': 'application/json' },
      }));
      if (answer.status >= 400) throw new Error(`the fake provider's ${type} for Payment account ${paymentAccountId} was refused: ${answer.status} ${answer.body ?? ''}`);
    };

    const readyAccount = async (): Promise<string> => {
      const connected = await harness().as('Owner of Harbor', { subAccount: null }).driver('rest').call('payments.accounts.connect', { provider: 'fake' });
      if (!connected.ok) throw new Error(`Harbor's Owner could not connect a Payment account: ${JSON.stringify(connected.error)}`);
      const { id } = (connected.data as { account: { id: string } }).account;
      await providerEvent(id, 'account.updated', { ready: true, requirements: [], lossesCarriedBy: 'provider' });
      return id;
    };

    const sells = (context: Pick<ObjectMakerContext, 'call'>) =>
      oneAtATime(async (): Promise<{ accountId: string; brandId: string; paymentAccountId: string }> => {
        const { rows: places } = await migrator.query<{ account_id: string; brand_id: string }>(
          "SELECT b.account_id::text, b.id::text AS brand_id FROM brands b JOIN accounts a ON a.id = b.account_id WHERE a.name = 'Harbor' AND b.name = 'Harbor Digital'",
        );
        const place = places[0];
        if (!place) throw new Error('the seed has no Harbor Digital Brand');
        const { rows: selling } = await migrator.query<{ id: string }>(
          `SELECT a.id::text FROM brand_settings s JOIN payments.accounts a ON a.account_id = s.account_id AND a.id = s.payment_account_id
            WHERE s.account_id = $1 AND s.brand_id = $2 AND s.deleted_at IS NULL AND a.sub_account_id IS NULL AND a.deleted_at IS NULL AND a.status = 'ready'`,
          [place.account_id, place.brand_id],
        );
        const sellingId = selling[0]?.id;
        if (sellingId !== undefined) return { accountId: place.account_id, brandId: place.brand_id, paymentAccountId: sellingId };
        const paymentAccountId = await readyAccount();
        await context.call('brands.payment-account.set', { brandId: place.brand_id, paymentAccountId });
        return { accountId: place.account_id, brandId: place.brand_id, paymentAccountId };
      });

    const newClient = async (context: Pick<ObjectMakerContext, 'call'>, name = `Client ${tag()}`): Promise<string> => String((await context.call('clients.create', { name, timeZone: 'UTC' }))['id']);

    const exampleFills: Record<string, ExampleFill> = {
      'accounts.partner-cloud.update': async () => {
        await migrator.query('UPDATE partners.settings SET data = data || $1::jsonb WHERE id', [
          { mode: 'both', cloudUrl: 'https://cloud.example.org/agency/partners' },
        ]);
        return {};
      },
      'rebilling.set': async (context) => {
        await sells(context);
        return { target: { subAccountId: await newClient(context) }, rebill: true, markupBps: 15_000 };
      },
      'clients.features.set': async (context) => ({ target: { subAccountId: context.subAccountId ?? (await newClient(context)) } }),
      'client-plans.change': async ({ input, call }) => {
        const preview = await call('client-plans.change.preview', { subAccountId: input['subAccountId'], clientPlanId: input['clientPlanId'] }).catch(() => null);
        return preview ? { quote: preview['quote'] } : {};
      },
    };

    const newPlan = async (context: ObjectMakerContext): Promise<string> => {
      const { brandId } = await sells(context);
      return String((await context.call('client-plans.create', { brandId, name: `Plan ${tag()}`, price: { amountMicros: 10_000_000, currency: 'USD' }, interval: 'month' }))['id']);
    };

    const pay = async (subscription: Assigned): Promise<void> => {
      const { amountMicros, currency } = subscription.price;
      await providerEvent(subscription.paymentAccountId, 'payment.succeeded', { paymentId: `pay_${randomUUID()}`, amountMicros, currency, subscriptionId: subscription.id });
      const { rows } = await migrator.query<{ status: string }>('SELECT status FROM plan_subscriptions WHERE id = $1', [subscription.id]);
      if (rows[0]?.status !== 'active') throw new Error(`subscription ${subscription.id} is ${rows[0]?.status ?? 'missing'} after its payment, not active`);
    };

    const onAPlan = async (context: ObjectMakerContext, subAccountId: string): Promise<string> => {
      const { rows } = await migrator.query<{ id: string; status: string; payment_account_id: string; price: Assigned['price'] }>(
        "SELECT id::text, status, payment_account_id::text, price FROM plan_subscriptions WHERE sub_account_id = $1 AND status <> 'ended' ORDER BY created_at DESC LIMIT 1",
        [subAccountId],
      );
      const current = rows[0];
      if (current && ['active', 'trialing', 'past-due'].includes(current.status)) return current.id;
      if (current?.status === 'awaiting-payment') {
        await pay({ id: current.id, paymentAccountId: current.payment_account_id, price: current.price });
        return current.id;
      }
      const clientPlanId = await newPlan(context);
      const { subscription } = (await context.call('client-plans.assign', { subAccountId, clientPlanId })) as unknown as { subscription: Assigned };
      await pay(subscription);
      return subscription.id;
    };

    const toHandOver = async (context: ObjectMakerContext): Promise<string> => {
      if (context.subAccountId === null) return newClient(context);
      const h = harness();
      await migrator.query(
        `INSERT INTO sub_account_user_roles (sub_account_id, account_id, user_id, built_in) VALUES ($1, $2, $3, 'owner')
         ON CONFLICT (sub_account_id, account_id, user_id) DO UPDATE SET built_in = 'owner', role_id = NULL`,
        [context.subAccountId, h.world.account('Harbor').id, h.world.user('Owner of Harbor').id],
      );
      return context.subAccountId;
    };

    return {
      tools: moduleTools('account'),
      principals: { sources: { switches: createModuleSwitches(pools.migrator), workflows: createPlanPrincipals(pools.migrator) } },
      exampleFills,
      makers: {
        'handovers:subAccount': toHandOver,
        'handovers:toAccount': () => Promise.resolve(harness().world.account('Kestrel').id),
        'accounts.operating-business:setup': (context) => oneAtATime(async () => {
          const accountId = harness().world.account('Harbor').id;
          const current = await migrator.query<{ operating_business_id: string | null }>('SELECT operating_business_id FROM accounts WHERE id = $1', [accountId]);
          const existing = current.rows[0]?.operating_business_id;
          if (existing) return existing;
          const id = await newClient(context, 'Harbor operating business');
          await migrator.query('UPDATE accounts SET operating_business_id = $2 WHERE id = $1', [accountId, id]);
          return id;
        }),
        'rebilling:subAccount': async (context) => {
          await sells(context);
          const subAccountId = await newClient(context);
          for (const item of ['texts', 'calls', 'email', 'ai', 'numbers']) await context.call('rebilling.set', { target: { subAccountId }, item, rebill: true, markupBps: 15_000 });
          return subAccountId;
        },
        'brands:paymentAccount': () => readyAccount(),
        'reselling:setup': async (context) => {
          const { brandId } = await sells(context);
          await context.call('reselling.price.set', { productKey: RESOLD, brandId, price: { amountMicros: 59_000_000, currency: 'USD' }, interval: 'month' });
          return '';
        },
        'client-plans:clientPlan': (context) => newPlan(context),
        'client-plans:subAccount': async (context) => {
          if (context.tool === 'client-plans.assign') return newClient(context);
          const subAccountId = context.subAccountId ?? (await newClient(context));
          if (context.tool !== 'client-plans.restart') await onAPlan(context, subAccountId);
          return subAccountId;
        },
        'client-plans:subscription': async (context) => {
          const made = context.made['subAccountId'];
          const subAccountId = typeof made === 'string' ? made : context.subAccountId ?? await newClient(context);
          if (context.tool !== 'client-plans.restart') return onAPlan(context, subAccountId);
          const { rows } = await migrator.query<{ id: string }>(
            "SELECT id FROM plan_subscriptions WHERE sub_account_id = $1 AND status = 'cancelling'", [subAccountId],
          );
          if (rows[0]) return rows[0].id;
          const subscriptionId = await onAPlan(context, subAccountId);
          await context.call('client-plans.cancel', { subAccountId, subscriptionId });
          return subscriptionId;
        },
        'client-plans.subscriptions:subscription': async (context) => onAPlan(context, await newClient(context)),
        'client-plans.subscriptions:paymentAccount': () => readyAccount(),
        'clients:client': async (context) => {
          if (context.subAccountId !== null) return context.subAccountId;
          return newClient(context, context.tool === 'clients.delete' || context.tool === 'clients.restore' ? 'Cedar' : undefined);
        },
        'handovers:handover': async (context) => {
          const h = harness();
          if (context.tool === 'handovers.accept') return offerFromKestrel(h, { toAccountId: h.world.account('Harbor').id });
          const offer = await context.call('handovers.start', { subAccountId: await toHandOver(context), toAccountId: h.world.account('Kestrel').id });
          return String(offer['id']);
        },
        'handovers.link:link': () => offerFromKestrel(harness(), { email: harness().world.user('Owner of Harbor').email }),
        'reselling:reselling': async (context) => {
          const { brandId, paymentAccountId } = await sells(context);
          const price = { amountMicros: 59_000_000, currency: 'USD' };
          await context.call('reselling.price.set', { productKey: RESOLD, brandId, price, interval: 'month' });
          const bought = (await context.call('reselling.subscribe', { productKey: RESOLD })) as unknown as { id: string; checkoutId: string };
          await providerEvent(paymentAccountId, 'payment.succeeded', { paymentId: `pay_${randomUUID()}`, ...price, checkoutId: bought.checkoutId });
          const { rows } = await migrator.query<{ status: string }>('SELECT status FROM resale_subscriptions WHERE id = $1', [bought.id]);
          if (rows[0]?.status !== 'active') throw new Error(`resold subscription ${bought.id} is ${rows[0]?.status ?? 'missing'} after its payment, not active`);
          return bought.id;
        },
        'client-plans.signups:signup': async (context) => {
          const t = tag();
          const { accountId, brandId, paymentAccountId } = await sells(context);
          const approve = context.tool === 'client-plans.signups.approve';
          const plan = await context.call('client-plans.create', { brandId, name: `Sign-ups ${t}`, price: { amountMicros: 10_000_000, currency: 'USD' }, interval: 'month', approveSignups: approve });
          if (!approve) {
            const role = await context.call('roles.create', { name: `Without Client plans ${t}`, rights: { contacts: ['view'] } });
            await migrator.query('UPDATE client_plans SET set_up_built_in = NULL, set_up_role_id = $2 WHERE id = $1', [plan['id'], role['id']]);
          }
          const id = randomUUID();
          await migrator.query(
            `INSERT INTO plan_signups (account_id, id, client_plan_id, business_name, email, checkout_id, payment_account_id,
                                       paid_at, paid_provider, paid_event_id, paid_payment_id, paid_amount_micros, paid_currency)
             VALUES ($1, $2, $3, $4, $5, $6, $7, now(), 'fake', $8, $9, 10000000, 'USD')`,
            [accountId, id, plan['id'], `Sign-up ${t}`, `signup-${t}@example.com`, randomUUID(), paymentAccountId, `evt_${t}`, `pay_${t}`],
          );
          return id;
        },
        'accounts.close:record': async () => {
          const { rows } = await pools.migrator.query<{ id: string }>(
            `SELECT r.id FROM records r JOIN accounts a ON a.id = r.account_id
              WHERE a.name = 'Harbor' AND r.kind = 'contact' AND r.deleted_at IS NULL ORDER BY r.id LIMIT 1`,
          );
          return rows[0]?.id ?? randomUUID();
        },
      },
    };
  },
});
