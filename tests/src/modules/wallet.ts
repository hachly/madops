// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { execFileSync } from 'node:child_process';
import { cardOnFile } from '@mados/billing';
import { brandPaymentAccount } from '@mados/brands';
import { FAKE_SECRET, clientCards, fakeProvider, type PaymentProvider } from '@mados/payments';
import { newId } from '@mados/shared';
import { feeKindOf } from '@mados/twilio';
import type { PriceLine } from '@mados/wallet';
import type pg from 'pg';
import { RELAY_STRIPE, ownBusinessOf, relayPaymentSecret } from './payments.ts';
import { bridgeMethods, bridged, rustServerBinary } from '../rust-server.ts';
import type { Harness } from '../boot.ts';
import { defineHarnessModule, type ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';

export const HARNESS_PRICES: Record<string, PriceLine> = {
  'a2p.brand.standard': { price: 46_000_000n, cost: 46_000_000n, provider: 'carrier' },
  'a2p.brand.low-volume': { price: 4_500_000n, cost: 4_500_000n, provider: 'carrier' },
  'a2p.brand.sole-proprietor': { price: 4_500_000n, cost: 4_500_000n, provider: 'carrier' },
  'a2p.brand.vetting': { price: 41_500_000n, cost: 41_500_000n, provider: 'carrier' },
  'a2p.brand.appeal': { price: 11_000_000n, cost: 11_000_000n, provider: 'carrier' },
  'a2p.brand.authentication-retry': { price: 12_500_000n, cost: 12_500_000n, provider: 'carrier' },
  'a2p.campaign': { price: 15_000_000n, cost: 15_000_000n, provider: 'carrier' },
  'a2p.campaign.month.standard': { price: 10_000_000n, cost: 10_000_000n, provider: 'carrier' },
  'a2p.campaign.month.low-volume': { price: 1_500_000n, cost: 1_500_000n, provider: 'carrier' },
  'a2p.campaign.month.sole-proprietor': { price: 2_000_000n, cost: 2_000_000n, provider: 'carrier' },
  'a2p.campaign.month.charity': { price: 3_000_000n, cost: 3_000_000n, provider: 'carrier' },
  'a2p.campaign.month.emergency': { price: 5_000_000n, cost: 5_000_000n, provider: 'carrier' },
  'a2p.campaign.month.agents-franchises': { price: 30_000_000n, cost: 30_000_000n, provider: 'carrier' },
  'number.local.month': { price: 1_250_000n, cost: 900_000n, provider: 'carrier' },
  'number.mobile.month': { price: 1_250_000n, cost: 900_000n, provider: 'carrier' },
  'number.toll-free.month': { price: 2_250_000n, cost: 1_800_000n, provider: 'carrier' },
  lookup: { price: 7_000n, cost: 4_000n, provider: 'carrier' },
  'email.validation': { price: 2_500n, cost: 2_500n, provider: 'ses' },
  'reputation.competitor-lookup': { price: 18_000n, cost: 12_000n, provider: 'listings' },
  'prospects.search': { price: 45_000n, cost: 25_000n, provider: 'prospects' },
  'prospects.audit': { price: 450_000n, cost: 250_000n, provider: 'prospects' },
  'sms.out': { price: 8_300n, cost: 7_900n, provider: 'carrier' },
  'sms.in': { price: 8_300n, cost: 7_900n, provider: 'carrier' },
  'mms.out': { price: 21_000n, cost: 16_000n, provider: 'carrier' },
  'mms.in': { price: 21_000n, cost: 16_000n, provider: 'carrier' },
  'voice.out': { price: 14_000n, cost: 13_000n, provider: 'carrier' },
  'voice.in': { price: 14_000n, cost: 8_500n, provider: 'carrier' },
  'voice.tollfree.in': { price: 26_000n, cost: 22_000n, provider: 'carrier' },
  'voice.drop': { price: 19_000n, cost: 11_000n, provider: 'carrier' },
  'voice.amd': { price: 8_500n, cost: 6_000n, provider: 'carrier' },
  'voice.app': { price: 4_500n, cost: 3_000n, provider: 'carrier' },
  'voice.sip': { price: 1_500n, cost: 0n, provider: 'livekit' },
  'voice.conference': { price: 2_250n, cost: 1_600n, provider: 'carrier' },
  'sms.failed': { price: 1_100n, cost: 800n, provider: 'carrier' },
  'voice.transcript': { price: 21_000n, cost: 12_000n, provider: 'model' },
  'voice.transcript.live': { price: 30_000n, cost: 24_000n, provider: 'carrier' },
  'ai.in': { per: 1_000, price: 750n, cost: 300n, provider: 'model' },
  'ai.out': { per: 1_000, price: 3_750n, cost: 2_500n, provider: 'model' },
  'ai.pro.in': { per: 1_000, price: 10_000n, cost: 4_000n, provider: 'model' },
  'ai.pro.out': { per: 1_000, price: 30_000n, cost: 20_000n, provider: 'model' },
  'ai.image': { price: 40_000n, cost: 20_000n, provider: 'model' },
  'ai.search': { price: 10_000n, cost: 5_000n, provider: 'search' },
  'ai.video': { price: 200_000n, cost: 150_000n, provider: 'model' },
  'ai.computer': { price: 20_000n, cost: 10_000n, provider: 'browser' },
  'ai.voice': { price: 60_000n, cost: 25_000n, provider: 'livekit' },
  'code.run': { per: 1_000, price: 1_800n, cost: 1_200n, provider: 'code-runtime' },
  'email.out': { price: 600n, cost: 250n, provider: 'ses' },
};
for (const [country, price] of Object.entries({ AU: 51_500n, CA: 8_300n, DE: 112_000n, ES: 87_500n, GB: 56_000n, GE: 168_400n })) HARNESS_PRICES[`sms.out.${country.toLowerCase()}`] = { price, cost: price, provider: 'carrier' };
HARNESS_PRICES['mms.out.ca'] = { price: 21_000n, cost: 16_000n, provider: 'carrier' };

const CARRIER_EXPORTS = new Set(['carrier', 'twilio', 'telnyx']);

const HELD_CARD = { token: 'saved_fake_pm_mastercard_5555', brand: 'mastercard', last4: '5555', expMonth: 12, expYear: 2030 };

async function rebilled(context: ObjectMakerContext, subAccountId: string): Promise<string> {
  await context.call('rebilling.set', { target: { subAccountId }, item: 'texts', rebill: true, markupBps: 15_000 });
  return subAccountId;
}

async function clientWithCard(migrator: pg.Pool, context: ObjectMakerContext): Promise<string> {
  const subAccountId = context.subAccountId ?? String((await context.call('clients.create', { name: `Card client ${newId().slice(-8)}`, timeZone: 'UTC' }))['id']);
  const client = await migrator.connect();
  try {
    await client.query('BEGIN');
    const { rows } = await client.query<{ account_id: string; brand_id: string; name: string }>(
      'SELECT s.account_id, s.brand_id, b.name FROM public.sub_accounts s JOIN public.brands b ON b.account_id = s.account_id AND b.id = s.brand_id WHERE s.id = $1',
      [subAccountId],
    );
    const sub = rows[0];
    if (!sub) throw new Error(`no Sub-account ${subAccountId}`);
    await client.query(`SELECT pg_advisory_xact_lock(hashtextextended('harness.brand-sales:' || $1, 0))`, [sub.brand_id]);
    const selling = await client.query<{ id: string }>(
      `SELECT a.id FROM public.brand_settings s JOIN payments.accounts a ON a.account_id = s.account_id AND a.id = s.payment_account_id
        WHERE s.account_id = $1 AND s.brand_id = $2 AND s.deleted_at IS NULL AND a.sub_account_id IS NULL AND a.deleted_at IS NULL AND a.status = 'ready' AND a.provider = 'fake'`,
      [sub.account_id, sub.brand_id],
    );
    let paymentAccountId = selling.rows[0]?.id;
    if (paymentAccountId === undefined) {
      paymentAccountId = newId();
      await client.query(
        `INSERT INTO payments.accounts (account_id, id, sub_account_id, provider, provider_account_id, label, status, losses_carried_by, created_at)
         VALUES ($1, $2, NULL, 'fake', $3, $4, 'ready', 'provider', now())`,
        [sub.account_id, paymentAccountId, `acct_fake_${paymentAccountId.replace(/-/g, '').slice(-16)}`, `${sub.name} sales`],
      );
      await client.query(
        `INSERT INTO public.brand_settings (account_id, brand_id, neutral_host, payment_account_id) VALUES ($1, $2, $3, $4)
         ON CONFLICT (account_id, brand_id) DO UPDATE SET payment_account_id = EXCLUDED.payment_account_id, version = brand_settings.version + 1`,
        [sub.account_id, sub.brand_id, `sales-${sub.brand_id.replace(/-/g, '').slice(-8)}.brands.example`, paymentAccountId],
      );
    }
    await client.query(
      `INSERT INTO wallet.billing_card (sub_account_id, account_id, provider, payment_account_id, provider_token, brand, last4, exp_month, exp_year)
       VALUES ($1, $2, 'fake', $3, $4, $5, $6, $7, $8)
       ON CONFLICT (sub_account_id, account_id) DO UPDATE
         SET provider = EXCLUDED.provider, payment_account_id = EXCLUDED.payment_account_id, provider_token = EXCLUDED.provider_token, brand = EXCLUDED.brand,
             last4 = EXCLUDED.last4, exp_month = EXCLUDED.exp_month, exp_year = EXCLUDED.exp_year, changed_at = now(), version = wallet.billing_card.version + 1
         WHERE wallet.billing_card.payment_account_id IS DISTINCT FROM EXCLUDED.payment_account_id`,
      [subAccountId, sub.account_id, paymentAccountId, HELD_CARD.token, HELD_CARD.brand, HELD_CARD.last4, HELD_CARD.expMonth, HELD_CARD.expYear],
    );
    await client.query('COMMIT');
    return subAccountId;
  } catch (error) {
    await client.query('ROLLBACK');
    throw error;
  } finally {
    client.release();
  }
}

async function reservationOf(migrator: pg.Pool, context: ObjectMakerContext, harness: () => Harness): Promise<string> {
  const { rows: clock } = await migrator.query<{ at: Date }>('SELECT now() AS at');
  const email = { to: `held-${newId().slice(-12)}@example.com`, subject: 'Your receipt', text: 'Thank you.', purpose: 'informational:receipts' };
  let subAccountId = context.subAccountId;
  if (subAccountId === null) {
    const h = harness();
    subAccountId = h.world.subAccount('Birch').id;
    const sent = await h.as('Owner of Harbor', { subAccount: 'Birch' }).driver('rest').call('email.send', email);
    if (!sent.ok) throw new Error(`email.send in Birch, to have the Wallet hold a reservation, failed: ${JSON.stringify(sent.error)}`);
  } else {
    await context.call('email.send', email);
  }
  const { rows } = await migrator.query<{ id: string }>(
    "SELECT id::text FROM wallet.reservation WHERE sub_account_id = $1 AND item = 'email.out' AND created_at >= $2 ORDER BY created_at DESC LIMIT 1",
    [subAccountId, clock[0]?.at ?? new Date(0)],
  );
  const id = rows[0]?.id;
  if (id === undefined) throw new Error(`email.send left no Wallet reservation in ${subAccountId}`);
  return id;
}

const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function chargedUsage(migrator: pg.Pool, context: ObjectMakerContext, harness: () => Harness): Promise<string> {
  const h = harness();
  const place = context.subAccountId === null ? h.world.subAccount('Birch') : h.world.subAccounts.find((sub) => sub.id === context.subAccountId);
  if (!place) throw new Error(`no Sub-account ${String(context.subAccountId)} of the seed to look a phone up in`);
  const owner = h.as('Owner of Harbor', { subAccount: place.name }).driver('rest');
  const contact = await owner.call('contacts.create', { firstName: `Lookup ${newId().slice(-8)}` });
  if (!contact.ok) throw new Error(`contacts.create in ${place.name}, for a phone to look up, failed: ${JSON.stringify(contact.error)}`);
  const looked = await owner.call('phone-lookups.run', { contactId: (contact.data as { id: string }).id, phone: '+12025550199' });
  if (!looked.ok) throw new Error(`phone-lookups.run in ${place.name}, for a charge to reverse, failed: ${JSON.stringify(looked.error)}`);
  const entryId = looked.operation?.entryId;
  if (typeof entryId !== 'string') throw new Error('phone-lookups.run answered no Activity log entry, so its usage cannot be found');
  const { rows: raised } = await migrator.query<{ key: string }>(
    `SELECT data->>'key' AS key FROM outbox_events WHERE account_id = $1 AND activity_id = $2 AND kind = 'business' AND event_type = 'usage.recorded'`,
    [place.accountId, entryId],
  );
  const key = raised[0]?.key;
  if (key === undefined) throw new Error('phone-lookups.run raised no usage for the Wallet to charge');
  const until = Date.now() + 15_000;
  for (;;) {
    const { rows } = await migrator.query<{ id: string; charge: string }>(
      `SELECT u.id::text,
              coalesce((SELECT sum(l.amount) FROM wallet.line l WHERE l.sub_account_id = u.sub_account_id AND l.op_id = u.op_id AND l.ledger = 'USD' AND l.kind IN ('settle', 'charge')), 0)::text AS charge
         FROM wallet.usage_event u WHERE u.sub_account_id = $1 AND u.op_id = $2`,
      [place.id, key],
    );
    const usage = rows[0];
    if (usage && BigInt(usage.charge) > 0n) return usage.id;
    if (Date.now() > until) throw new Error(`the Wallet did not charge the lookup's usage ${key} within 15 s: ${JSON.stringify(rows)}`);
    await pause(50);
  }
}

export async function withEmptyWallet<T>(migrator: pg.Pool, accountId: string, fn: () => Promise<T>): Promise<T> {
  for (const until = Date.now() + 5_000; Date.now() < until; ) {
    const { rows } = await migrator.query<{ waiting: boolean }>(
      `SELECT EXISTS (SELECT 1 FROM outbox_events e WHERE e.account_id = $1 AND e.kind = 'business' AND e.event_type IN ('usage.recorded', 'usage.tokens.recorded')
                        AND NOT EXISTS (SELECT 1 FROM outbox_receipts r WHERE r.consumer = 'wallet.usage' AND r.event_id = e.event_id)) AS waiting`,
      [accountId],
    );
    if (rows[0]?.waiting !== true) break;
    await pause(50);
  }
  const { rows: held } = await migrator.query<{ id: string; held: string }>(
    `UPDATE wallet.balance_row b SET available = 0, cause = 'opening'
       FROM (SELECT id, available FROM wallet.balance_row WHERE account_id = $1 AND available > 0 ORDER BY id FOR UPDATE) old
      WHERE b.id = old.id RETURNING b.id::text, old.available::text AS held`,
    [accountId],
  );
  try {
    return await fn();
  } finally {
    for (const row of held) await migrator.query("UPDATE wallet.balance_row SET available = available + $2::bigint, cause = 'opening' WHERE id = $1", [row.id, row.held]);
  }
}

export default defineHarnessModule({
  name: 'wallet',
  after: ['records'],
  compose: ({ pools, fakes, options, harness, rust }) => {
    const unfinished = (provider: PaymentProvider): PaymentProvider => ({
      ...provider,
      charge: async (request) => {
        const answer = await provider.charge(request);
        return answer.status === 'succeeded' && fakes.payments.unknown.has(answer.id) ? { id: answer.id, status: 'processing' as const } : answer;
      },
    });
    const platformPayments = cardOnFile({ pools, provider: options.relay?.ownPayments ? ownBusinessOf(fakes, pools.migrator) : unfinished(fakeProvider(fakes.payments)) });
    const platformEvents = options.relay?.ownPayments ? { provider: RELAY_STRIPE, secret: relayPaymentSecret(null) } : { provider: 'fake', secret: FAKE_SECRET };
    const cards = clientCards({
      migrator: pools.migrator,
      providers: [unfinished(fakeProvider(fakes.payments)), unfinished(fakeProvider(fakes.payments, { id: 'fake-b', title: 'Second fake provider' }))],
      sellingAccount: brandPaymentAccount({ migrator: pools.migrator }),
    });
    const providerBilling = {
      records: (provider: string, day: string) => (CARRIER_EXPORTS.has(provider) ? fakes.carrier.billing.records(provider, day) : Promise.resolve(null)),
      fees: { provider: 'carrier', kindOf: feeKindOf, billed: async (day: string) => (await fakes.carrier.billing.fees('carrier', day)).map((f) => ({ subAccountId: f.subAccountId, kind: f.kind, cost: f.cost })) },
    };
    const plain = (value: unknown): unknown => JSON.parse(JSON.stringify(value ?? null, (_key, v: unknown) => (typeof v === 'bigint' ? v.toString() : v))) as unknown;
    const paymentMethods = ['charge', 'savedCard', 'find', 'refund', 'findRefund', 'card'].filter((method) => typeof Reflect.get(platformPayments, method) === 'function');
    bridgeMethods((route, handler) => rust.bridge(route, handler), 'fakes/wallet/platformPayments', platformPayments, paymentMethods);
    bridgeMethods((route, handler) => rust.bridge(route, handler), 'fakes/wallet/clientCards', cards, ['save', 'target', 'charge', 'find']);
    rust.bridge('fakes/providerBilling/records', bridged(async (provider, day) => plain(await providerBilling.records(String(provider), String(day)))));
    rust.bridge('fakes/providerBilling/fees', bridged(async (_provider, day) => plain(await providerBilling.fees.billed(String(day)))));
    rust.bridge(
      'wallet/harness',
      bridged(() =>
        plain({
          book: { version: 1, validFrom: '2000-01-01T00:00:00.000Z', items: HARNESS_PRICES },
          limits: options.wallet?.limits ?? null,
          platformPayments: { provider: platformPayments.provider, methods: paymentMethods },
          platformEvents,
        }),
      ),
    );

    return {
      tools: moduleTools('wallet'),
      exampleFills: {
        'wallet.promotional.grant': () => Promise.resolve({ accountId: harness().world.account('Harbor').id, amount: { amountMicros: 1_000_000, currency: 'USD' }, reason: 'Covers a test of the invariants' }),
        'wallet.refunds.legal': async () => {
          const h = harness();
          const owner = h.as('Owner of Harbor', { subAccount: null }).driver('rest');
          const topped = await owner.call('wallet.topups.create', { amount: { amountMicros: 20_000_000, currency: 'USD' } });
          if (!topped.ok) throw new Error(`Harbor's Owner could not top up: ${JSON.stringify(topped.error)}`);
          const harbor = h.world.account('Harbor').id;
          const { rows } = await pools.migrator.query<{ payment_ref: string | null }>(
            "SELECT payment_ref FROM wallet.topup WHERE account_id = $1 AND sub_account_id IS NULL AND state = 'posted' AND payment_ref IS NOT NULL ORDER BY day DESC, id DESC LIMIT 1",
            [harbor],
          );
          const paymentId = rows[0]?.payment_ref;
          if (!paymentId) throw new Error("Harbor's top-up has no payment the provider took");
          return { accountId: harbor, paymentId, amount: { amountMicros: 1_000_000, currency: 'USD' } };
        },
      },
      makers: {
        'wallet.billing-card:subAccount': (context) => clientWithCard(pools.migrator, context),
        'wallet.caps:subAccount': async ({ subAccountId, call }) =>
          subAccountId ?? String((await call('clients.create', { name: `Capped ${newId().slice(-8)}`, timeZone: 'UTC' }))['id']),
        'wallet.alerts:setup': async (context) => {
          const subAccountId = await rebilled(context, await clientWithCard(pools.migrator, context));
          await pools.migrator.query('DELETE FROM wallet.alert_setting WHERE sub_account_id = $1', [subAccountId]);
          return '';
        },
        'wallet.auto-recharge:setup': async (context) => {
          await rebilled(context, await clientWithCard(pools.migrator, context));
          return '';
        },
        'wallet.client-topups:subAccount': async (context) => rebilled(context, await clientWithCard(pools.migrator, context)),
        'wallet.topups:topup': async (context) => {
          const made = await context.call('wallet.topups.create', { amount: { amountMicros: 1_000_000, currency: 'USD' } });
          return String((made['topUp'] as { id: unknown }).id);
        },
        'wallet.client-topups:topup': async (context) => {
          const subAccountId = await rebilled(context, await clientWithCard(pools.migrator, context));
          const view = await context.call('wallet.get', context.subAccountId === null ? { subAccountId } : {});
          const currency = (view['subAccountWallet'] as { available: { currency: string } } | null)?.available.currency ?? 'USD';
          const made = await context.call('wallet.client-topups.create', { subAccountId, amount: { amountMicros: 1_000_000, currency } });
          return String((made['topUp'] as { id: unknown }).id);
        },
        'wallet.reservations:reservation': (context) => reservationOf(pools.migrator, context, harness),
        'wallet.reversals:usage': (context) => chargedUsage(pools.migrator, context, harness),
        'wallet.reversals:reversal': async (context) => {
          const h = harness();
          const usageId = await chargedUsage(pools.migrator, { ...context, subAccountId: h.world.subAccount('Acme').id }, harness);
          const [operator] = h.operator('Harbor', { subAccount: 'Acme', mode: 'change' }).drivers;
          if (!operator) throw new Error('the approved Operator has no driver');
          const asked = await operator.call('wallet.reversals.create', { accountId: h.world.account('Harbor').id, usageIds: [usageId], reason: 'Sent twice by our bug' });
          if (!asked.ok) throw new Error(`wallet.reversals.create as the approved Operator failed: ${JSON.stringify(asked.error)}`);
          const id = String((asked.data as { id: unknown }).id);
          for (const until = Date.now() + 15_000; ; await pause(50)) {
            await rust.server().hook('wallet', 'sweep', {});
            const { rows } = await pools.migrator.query<{ state: string }>("SELECT state FROM wallet.reversal_request WHERE id = $1", [id]);
            if (rows[0] && rows[0].state !== 'requested') return id;
            if (Date.now() > until) throw new Error(`the Wallet did not apply reversal ${id} within 15 s: ${JSON.stringify(rows)}`);
          }
        },
      },
      operatorTools: ['wallet.reversals.create'],
    };
  },
});

export function readPriceBook(file?: string): Record<string, PriceLine> {
  const items = execFileSync(rustServerBinary(), file ? ['price-book', file] : ['price-book'], { encoding: 'utf8' });
  return JSON.parse(items, (key, value: unknown) => (key === 'cost' || key === 'price') && typeof value === 'string' ? BigInt(value) : value) as Record<string, PriceLine>;
}
