// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { walletRefused } from '@mados/shared';
import type { ClientBase } from 'pg';
import { SliceBatcher } from './batcher.ts';
import { RetryableAbort, poolOn, withTx, type Pool, type Tx } from './db.ts';
import { uuidv7 } from './ids.ts';
import { Accounts, PROMO, USD, agencyLedger, code, post, type Posting } from './ledger.ts';
import { formatMinor, max, min, roundDownToMinor, type Millionths } from './money.ts';
import { AI, PriceBook, TOKEN_ITEMS, billedItems, kindOf, planPrice, type PerUsd, type PlanMargins, type PriceLine, type Rate, type RateDetail, type RebillTerm } from './prices.ts';
import type { Principal } from './shared-shapes.ts';
import { IMPORT_VERSIONS_FROM, MOST_WITHDRAWN_BPS, WITHDRAW_GUARD_FROM, samePrice, stage, type SupplierPricing, type SupplierRead } from './supplier.ts';
import type {
  ChargeResult,
  ExtendResult,
  RefusalReason,
  ReserveRequest,
  ReserveResult,
  SettleResult,
  UsageReport,
  WalletConfig,
} from './types.ts';

export const defaultConfig = (now: () => number = Date.now): WalletConfig => ({
  clock: () => new Date(now()),
  refill: { kind: 'recentSpend', seconds: 6, min: 100_000n, max: 500_000_000n, maxShareOfAccountBps: 1_000 },
  idleMs: 30 * 60_000,
  deadlineMs: 15 * 60_000,
  longestHoldMs: 72 * 3_600_000,
  ai: { loops: 3, inTokens: 8_000, outTokens: 1_000 },
  sliceFloor: -1_000_000n,
  subFloor: -1_000_000n,
  inboundAllowance: 1_000_000n,
  batchMax: 200,
  currencyDecimals: 2,
});

const CLEAR = `(b.available >= 0 and (b.kind <> 'slice' or not exists (
  select 1 from wallet.deferred_charge d where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null)))`;

export const disputeKey = (dispute: string): string => `dispute:${dispute}`;
export const disputeWonKey = (dispute: string): string => `dispute-won:${dispute}`;
const ownReason = (dispute: string): string => `dispute ${dispute}`;

const reclaimable = (slice: string, idle: string): string =>
  `coalesce((select sum(i.available) from wallet.balance_row i
              where i.account_id = ${slice}.account_id and i.kind = 'slice' and i.sub_account_id <> ${slice}.sub_account_id and i.available > 0
                and (i.last_spend_at is null or i.last_spend_at < ${idle})
                and not exists (select 1 from wallet.deferred_charge d where d.account_id = i.account_id and d.sub_account_id = i.sub_account_id and d.applied_at is null)), 0)`;

const NOT_OWING = `not exists (select 1 from wallet.deferred_charge d where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null)`;

export type RefusalCode =
  | 'top_ups_final'
  | 'operators_only'
  | 'no_transfers_between_accounts'
  | 'refund_too_large'
  | 'legal_reason_required'
  | 'approval_required'
  | 'reversal_too_large'
  | 'not_found'
  | 'no_sub_account_wallet'
  | 'unknown_payment'
  | 'no_open_refund'
  | 'reservation_required'
  | 'one_rebilling_currency';

export class WalletRefusal extends Error {
  override name = 'WalletRefusal';
  readonly code: RefusalCode;
  readonly detail: Record<string, string>;
  constructor(code: RefusalCode, message: string, detail: Record<string, string> = {}) {
    super(message);
    this.code = code;
    this.detail = detail;
  }
}

type SubInfo = {
  accountId: string;
  subAccountId: string;
  sliceRow: string;
  subRow: string | null;
  rebill: boolean;
  ledger: string | null;
};
type AccountInfo = { accountId: string; row: string; currency: string | null };

export interface RefundRequest {
  opKey: string;
  accountId: string;
  paymentRef: string;
  amount: Millionths;
  state: 'requested' | 'paid' | 'failed';
  providerRefundId: string | null;
  askKey: string | null;
  asks: number;
  createdAt: Date;
}
type RefundRequestRow = {
  op_key: string;
  account_id: string;
  payment_ref: string;
  amount: string;
  state: RefundRequest['state'];
  provider_refund_id: string | null;
  ask_key: string | null;
  asks: number;
  created_at: Date;
};
const REFUND_COLUMNS = 'op_key, account_id, payment_ref, amount::text as amount, state, provider_refund_id, ask_key, asks, created_at';
const refundRequestOf = (r: RefundRequestRow): RefundRequest => ({
  opKey: r.op_key,
  accountId: r.account_id,
  paymentRef: r.payment_ref,
  amount: BigInt(r.amount),
  state: r.state,
  providerRefundId: r.provider_refund_id,
  askKey: r.ask_key,
  asks: r.asks,
  createdAt: r.created_at,
});
type RowKind = 'account' | 'slice' | 'sub_wallet';
export type RefillResult = { moved: Millionths; returned: Millionths; covered: boolean; paused: boolean };

type LineSpec = { ledger: string; kind: string; item: string | null; debit: string; credit: string; amount: Millionths; opId: string };

type Group = { lines: LineSpec[]; cause: string; limit: (kind: RowKind, rowId: string) => bigint | null };

type Move = { group: number; row: string; avail: bigint; res: bigint; limit: bigint | null; cause: string };

type OpenReservation = {
  id: string;
  op_id: string;
  state: string;
  item: string;
  price_version: number;
  priced_at: Date;
  slice_amount: string;
  sub_amount: string;
  unit_slice: string;
  unit_sub: string;
  is_batch: boolean;
  members_open: number;
  uses_floor: boolean;
  extensions: number;
  rebill: boolean;
  rebill_bps: number | null;
  rebill_per_usd_n: string | null;
  rebill_per_usd_d: string | null;
};

type RebillTerms = Map<string, { rebill: boolean; markupBps: number | null; currency: string }>;

const termOfReservation = (r: { rebill: boolean; rebill_bps: number | null; rebill_per_usd_n: string | null; rebill_per_usd_d: string | null }): RebillTerm | null =>
  !r.rebill
    ? null
    : r.rebill_bps === null
      ? 'account-price'
      : { markupBps: r.rebill_bps, ...(r.rebill_per_usd_n === null || r.rebill_per_usd_d === null ? {} : { perUsd: { n: BigInt(r.rebill_per_usd_n), d: BigInt(r.rebill_per_usd_d) } }) };

const rateOf = (term: RebillTerm | null): PerUsd | null => (term === null || term === 'account-price' ? null : (term.perUsd ?? null));

type SliceOp =
  | { kind: 'reserve'; req: ReserveRequest }
  | { kind: 'extend'; reservationId: string; n: number; units: bigint }
  | { kind: 'settle'; u: UsageReport }
  | { kind: 'charge'; u: UsageReport };

type Short = { short: 'slice' | 'sub'; required: Millionths; have?: Millionths; owed?: Millionths };
type SliceOpResult = ReserveResult | Short | SettleResult | ChargeResult | ExtendResult;

const isShort = (r: SliceOpResult): r is Short => typeof r === 'object' && 'short' in r;

const routedItem = (held: string, used: string): string => (used !== held && TOKEN_ITEMS[held] === undefined && used.startsWith(`${held}.`) ? used : held);
const s = (x: bigint | number): string => x.toString();
const OPEN = new Set(['held', 'unknown']);

export type Faults = {
  afterBatchSliceUpdate?: (opId: string) => void;
  hourCloseAfterPosting?: () => void;
  afterSliceMoves?: (subAccountId: string) => Promise<void>;
};

type Laned = { wallet: Wallet; op: SliceOp };

const lanes = new WeakMap<Pool, Map<number, SliceBatcher<Laned, SliceOpResult>>>();

const RATES_FRESH_MS = 7 * 86_400_000;

type DayRates = { day: string; perEuro: ReadonlyMap<string, string> };

const lastRates = new WeakMap<object, DayRates>();

let staleAlertedOn: string | null = null;

function decimalOf(text: string | undefined): { n: bigint; d: bigint } | null {
  const m = /^(\d+)(?:\.(\d+))?$/.exec((text ?? '').trim());
  if (m === null) return null;
  const fraction = m[2] ?? '';
  const n = BigInt(`${m[1] ?? '0'}${fraction}`);
  return n > 0n ? { n, d: 10n ** BigInt(fraction.length) } : null;
}

export function perUsdOf(currency: string, rates: { perEuro: ReadonlyMap<string, string> }): PerUsd | null {
  const c = currency.toUpperCase();
  const usd = decimalOf(rates.perEuro.get('USD'));
  const other = c === 'EUR' ? { n: 1n, d: 1n } : decimalOf(rates.perEuro.get(c));
  if (usd === null || other === null) return null;
  return { n: other.n * usd.d, d: other.d * usd.n };
}
function laneFor(pool: Pool, max: number): SliceBatcher<Laned, SliceOpResult> {
  let bySize = lanes.get(pool);
  if (!bySize) lanes.set(pool, (bySize = new Map<number, SliceBatcher<Laned, SliceOpResult>>()));
  let batcher = bySize.get(max);
  if (!batcher) {
    batcher = new SliceBatcher<Laned, SliceOpResult>(max, (lane, items) => {
      const first = items[0];
      if (first === undefined) return Promise.resolve([]);
      return first.wallet.applyOps(lane, items.map((x) => x.op));
    });
    bySize.set(max, batcher);
  }
  return batcher;
}

export class Wallet {
  readonly pool: Pool;
  readonly cfg: WalletConfig;
  readonly prices: PriceBook;
  readonly accounts = new Accounts();
  faults: Faults = {};
  private readonly subs = new Map<string, SubInfo>();
  private readonly owners = new Map<string, string>();
  private readonly accts = new Map<string, AccountInfo>();
  private readonly fxRates = new Map<string, PerUsd | null>();
  private readonly batcher: SliceBatcher<Laned, SliceOpResult>;

  constructor(pool: Pool, cfg: WalletConfig, prices = new PriceBook(cfg.boughtFromUs)) {
    this.pool = pool;
    this.cfg = cfg;
    this.prices = prices;
    this.batcher = laneFor(pool, Math.max(1, cfg.batchMax));
  }

  on(client: ClientBase): Wallet {
    const bound = new Wallet(poolOn(client), this.cfg, this.prices);
    bound.faults = this.faults;
    return bound;
  }

  get batchStats(): { batches: number; items: number; largest: number } {
    return this.batcher.stats;
  }

  private now(): Date {
    return this.cfg.clock();
  }

  async openAccount(o: { accountId: string; agencyCurrency?: string }): Promise<void> {
    const a = o.accountId;
    const P = this.pool;
    const ours = (code: string, ledger: string, type: string, accountId: string | null = null) => ({ code, ledger, type, accountId, liabilityHolder: 'ours' });
    await this.accounts.ensureMany(P, [
      ours(code.promoExpense, USD, 'promo_expense'),
      ours(code.refundsDue, USD, 'refunds_due'),
      ours(code.disputeFees, USD, 'dispute_fees'),
      ours(code.unattributed, USD, 'unattributed'),
      ours(code.stripeOurs, USD, 'payment_account'),
      ours(code.promoIssued, PROMO, 'promo_issued'),
      ours(code.promoUsed, PROMO, 'promo_used'),
      ours(code.wallet(a), USD, 'account_wallet', a),
      ours(code.promo(a), PROMO, 'promo_unspent', a),
    ]);
    const w = await this.accounts.id(P, code.wallet(a));
    await P.query(
      `insert into wallet.balance_row (id, kind, account_id, ledger, available_account_id, cause)
       values ($1, 'account', $2, $3, $4, 'open') on conflict do nothing`,
      [uuidv7(), a, USD, w],
    );
    if (o.agencyCurrency) await this.rebillingLedger(a, o.agencyCurrency);
    this.accts.delete(a);
  }

  private async rebillingLedger(accountId: string, currency: string): Promise<string> {
    const ledger = agencyLedger(accountId, currency);
    await this.accounts.ensure(this.pool, { code: code.agencyPayments(accountId), ledger, type: 'payment_account', accountId, liabilityHolder: 'agency' });
    const chosen = (await this.accounts.get(this.pool, code.agencyPayments(accountId))).ledger;
    if (chosen !== ledger) {
      const have = chosen.slice(accountId.length + 1);
      throw new WalletRefusal('one_rebilling_currency', `This Account rebills in ${have}; it cannot also rebill in ${currency}`, { currency: have });
    }
    this.accts.delete(accountId);
    return ledger;
  }

  async openSubAccount(o: {
    accountId: string;
    subAccountId: string;
    rebillCurrency?: string;
    sliceFloor?: Millionths;
    subFloor?: Millionths;
    refillChunk?: Millionths;
  }): Promise<void> {
    const { accountId: a, subAccountId: sub } = o;
    const P = this.pool;
    const mine = (code: string, ledger: string, type: string, liabilityHolder: string) => ({ code, ledger, type, accountId: a, subAccountId: sub, liabilityHolder });
    const rebillLedger = o.rebillCurrency ? await this.rebillingLedger(a, o.rebillCurrency) : null;
    const sliceFloor = o.sliceFloor ?? this.cfg.sliceFloor;
    const accounts = [mine(code.slice(a, sub), USD, 'budget_slice', 'ours'), mine(code.held(a, sub), USD, 'reserved', 'ours')];
    if (rebillLedger) accounts.push(mine(code.cw(a, sub), rebillLedger, 'sub_account_wallet', 'agency'), mine(code.cwHeld(a, sub), rebillLedger, 'reserved', 'agency'));
    await this.accounts.ensureMany(P, accounts);
    const sl = await this.accounts.id(P, code.slice(a, sub));
    const hd = await this.accounts.id(P, code.held(a, sub));
    await P.query(
      `insert into wallet.balance_row (id, kind, account_id, sub_account_id, ledger, available_account_id, reserved_account_id, floor, inbound_limit, refill_chunk, cause)
       values ($1, 'slice', $2, $3, $4, $5, $6, $7, $8, $9, 'open') on conflict do nothing`,
      [uuidv7(), a, sub, USD, sl, hd, s(sliceFloor), s(sliceFloor - this.cfg.inboundAllowance), o.refillChunk === undefined ? null : s(o.refillChunk)],
    );
    if (rebillLedger) {
      const ledger = rebillLedger;
      const cw = await this.accounts.id(P, code.cw(a, sub));
      const ch = await this.accounts.id(P, code.cwHeld(a, sub));
      const subFloor = o.subFloor ?? this.cfg.subFloor;
      await P.query(
        `insert into wallet.balance_row (id, kind, account_id, sub_account_id, ledger, available_account_id, reserved_account_id, floor, inbound_limit, cause)
         values ($1, 'sub_wallet', $2, $3, $4, $5, $6, $7, $8, 'open') on conflict do nothing`,
        [uuidv7(), a, sub, ledger, cw, ch, s(subFloor), s(subFloor - this.cfg.inboundAllowance)],
      );
    }
    this.subs.delete(`${a}/${sub}`);
    this.owners.delete(sub);
  }

  async publishPrices(version: number, validFrom: Date, items: Record<string, PriceLine>): Promise<void> {
    const lines = Object.entries(items);
    if (lines.length > 0) {
      await this.accounts.ensureMany(this.pool, lines.flatMap(([item, p]) => [
        { code: code.usage(item), ledger: USD, type: 'usage', liabilityHolder: 'ours' },
        { code: code.cost(p.provider), ledger: USD, type: 'cost', liabilityHolder: 'ours' },
        { code: code.owed(p.provider), ledger: USD, type: 'provider_liability', liabilityHolder: `provider:${p.provider}` },
      ]));
      await this.pool.query(
        `insert into wallet.price_book (version, item, per_units, price, cost, provider, valid_from)
         select $1, item, per_units, price, cost, provider, $2
         from unnest($3::text[], $4::int[], $5::bigint[], $6::bigint[], $7::text[]) as p(item, per_units, price, cost, provider)
         order by item on conflict do nothing`,
        [
          version,
          validFrom,
          lines.map(([item]) => item),
          lines.map(([, p]) => p.per ?? 1),
          lines.map(([, p]) => s(p.price)),
          lines.map(([, p]) => s(p.cost)),
          lines.map(([, p]) => p.provider),
        ],
      );
    }
    await this.prices.load(this.pool);
  }

  async setAgencyPrice(accountId: string, currency: string, item: string, price: Millionths, validFrom: Date): Promise<void> {
    const ledger = await this.rebillingLedger(accountId, currency);
    await this.pool.query(
      `insert into wallet.agency_price (account_id, item, valid_from, currency, price) values ($1, $2, $3, $4, $5)
       on conflict (account_id, item, valid_from) do update set price = excluded.price, currency = excluded.currency`,
      [accountId, item, validFrom, currency, s(price)],
    );
    await this.accounts.ensure(this.pool, { code: code.rebill(accountId, item), ledger, type: 'rebill', accountId, liabilityHolder: 'agency' });
    await this.prices.load(this.pool);
  }

  async reloadPrices(): Promise<void> {
    await this.prices.load(this.pool);
  }

  async publishSupplierRates(read: SupplierRead, pricing: SupplierPricing): Promise<{ outcome: 'published' | 'confirmed' | 'refused'; version: number | null; published: number; withdrawn: number; confirmed: number; why?: string }> {
    const now = this.now();
    const record = async (q: Tx | null, o: { outcome: string; version: number | null; published: number; withdrawn: number; confirmed: number; why: string | null }) => {
      const sql = `insert into wallet.price_import (id, provider, started_at, finished_at, outcome, version, published, withdrawn, confirmed, unpriced, why) values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)`;
      const values = [uuidv7(), read.provider, read.readAt, this.now(), o.outcome, o.version, o.published, o.withdrawn, o.confirmed, JSON.stringify([...read.unpriced, ...read.failed.map((f) => ({ item: `${f.scope}:*`, why: f.why }))]), o.why];
      if (q) await q.q(sql, values);
      else await this.pool.query(sql, values);
    };
    const staged = stage(read, pricing);
    if ('refused' in staged) {
      await record(null, { outcome: 'refused', version: null, published: 0, withdrawn: 0, confirmed: 0, why: staged.refused });
      await this.alert(null, 'price_import_refused', null, null, { provider: read.provider, why: staged.refused.slice(0, 2_000) });
      return { outcome: 'refused', version: null, published: 0, withdrawn: 0, confirmed: 0, why: staged.refused };
    }
    for (const r of staged.rates) await this.accounts.ensure(this.pool, { code: code.usage(r.item), ledger: USD, type: 'usage', liabilityHolder: 'ours' });
    await this.accounts.ensure(this.pool, { code: code.cost(read.provider), ledger: USD, type: 'cost', liabilityHolder: 'ours' });
    await this.accounts.ensure(this.pool, { code: code.owed(read.provider), ledger: USD, type: 'provider_liability', liabilityHolder: `provider:${read.provider}` });
    const complete = new Set(read.complete);
    const result = await withTx(this.pool, async (tx) => {
      await tx.q(`select pg_advisory_xact_lock(hashtext('wallet.price-import'))`);
      const newest = await tx.one<{ at: Date | null }>(`select max(started_at) as at from wallet.price_import where provider = $1 and outcome in ('published', 'confirmed')`, [read.provider]);
      if (newest.at !== null && newest.at.getTime() > read.readAt.getTime()) return { stale: `a newer read, of ${newest.at.toISOString()}, was published already` };
      const rows = await tx.q<{ item: string; version: number; per_units: number; price: string | null; cost: string | null; detail: RateDetail | null; withdrawn: boolean }>(
        `select distinct on (item) item, version, per_units, price, cost, detail, withdrawn from (
           select item, version, valid_from, per_units, price::text, cost::text, detail, false as withdrawn from wallet.price_book where source = 'import' and provider = $1
           union all
           select item, version, valid_from, 1, null, null, null, true from wallet.price_withdrawal where provider = $1) x
         order by item, valid_from desc, version desc`,
        [read.provider],
      );
      const current = new Map(rows.filter((x) => !x.withdrawn).map((x) => [x.item, x]));
      const changed = staged.rates.filter((r) => {
        const c = current.get(r.item);
        return c === undefined || !samePrice(r, { per: c.per_units, price: BigInt(c.price ?? '-1'), cost: BigInt(c.cost ?? '-1'), detail: c.detail });
      });
      const priced = new Set(staged.rates.map((r) => r.item));
      const withdraw = [...current.values()].filter((c) => !priced.has(c.item) && c.detail !== null && complete.has(c.detail.scope)).map((c) => c.item);
      if (current.size >= WITHDRAW_GUARD_FROM && BigInt(withdraw.length) * 10_000n > BigInt(current.size) * BigInt(MOST_WITHDRAWN_BPS)) {
        return { refused: `the read would withdraw ${withdraw.length} of ${current.size} imported prices at once` };
      }
      let version: number | null = null;
      if (changed.length > 0 || withdraw.length > 0) {
        const last = await tx.one<{ v: number | null }>(
          `select max(version) as v from (select version from wallet.price_book where version >= $1 union all select version from wallet.price_withdrawal where version >= $1) x`,
          [IMPORT_VERSIONS_FROM],
        );
        version = Math.max(IMPORT_VERSIONS_FROM, (last.v ?? IMPORT_VERSIONS_FROM - 1) + 1);
        if (changed.length > 0) {
          await tx.q(
            `insert into wallet.price_book (version, item, per_units, price, cost, provider, valid_from, source, detail)
             select $1, item, per, price, cost, $2, $3, 'import', detail from unnest($4::text[], $5::int[], $6::bigint[], $7::bigint[], $8::jsonb[]) as t(item, per, price, cost, detail)`,
            [version, read.provider, now, changed.map((r) => r.item), changed.map((r) => r.per), changed.map((r) => s(r.price)), changed.map((r) => s(r.cost)), changed.map((r) => JSON.stringify(r.detail))],
          );
        }
        if (withdraw.length > 0) {
          await tx.q(
            `insert into wallet.price_withdrawal (version, item, provider, valid_from, why) select $1, item, $2, $3, $4 from unnest($5::text[]) as t(item)`,
            [version, read.provider, now, `no longer in ${read.provider}'s price list, read complete at ${read.readAt.toISOString()}`, withdraw],
          );
          await tx.q(`delete from wallet.price_fresh where item = any($1::text[])`, [withdraw]);
        }
      }
      await tx.q(
        `insert into wallet.price_fresh (item, provider, confirmed_at, fresh_until) select item, $2, $3, $4 from unnest($1::text[]) as t(item)
         on conflict (item) do update set provider = excluded.provider, confirmed_at = excluded.confirmed_at, fresh_until = excluded.fresh_until`,
        [staged.rates.map((r) => r.item), read.provider, read.readAt, new Date(read.readAt.getTime() + pricing.freshForMs)],
      );
      const outcome = version === null ? ('confirmed' as const) : ('published' as const);
      await record(tx, { outcome, version, published: changed.length, withdrawn: withdraw.length, confirmed: staged.rates.length, why: null });
      return { outcome, version, published: changed.length, withdrawn: withdraw.length, confirmed: staged.rates.length };
    });
    if ('stale' in result) {
      await record(null, { outcome: 'refused', version: null, published: 0, withdrawn: 0, confirmed: 0, why: result.stale });
      return { outcome: 'refused', version: null, published: 0, withdrawn: 0, confirmed: 0, why: result.stale };
    }
    if ('refused' in result) {
      await record(null, { outcome: 'refused', version: null, published: 0, withdrawn: 0, confirmed: 0, why: result.refused });
      await this.alert(null, 'price_import_refused', null, null, { provider: read.provider, why: result.refused });
      return { outcome: 'refused', version: null, published: 0, withdrawn: 0, confirmed: 0, why: result.refused };
    }
    await this.prices.load(this.pool);
    return result;
  }

  async rates(at: Date = this.now(), accountId: string | null = null): Promise<Rate[]> {
    const margins = accountId === null ? null : await this.marginsFor(accountId);
    const rows = await this.pool.query<{ item: string; version: number; valid_from: Date; per_units: number; price: string; cost: string; provider: string; detail: RateDetail; fresh_until: Date | null }>(
      `select b.item, b.version, b.valid_from, b.per_units, b.price::text, b.cost::text, b.provider, b.detail, f.fresh_until
         from wallet.price_book b left join wallet.price_fresh f on f.item = b.item
        where b.source = 'import' and b.valid_from <= $1 order by b.item, b.valid_from desc, b.version desc`,
      [at],
    );
    const version = (() => {
      try {
        return this.prices.versionAt(at);
      } catch {
        return null;
      }
    })();
    const out: Rate[] = [];
    const done = new Set<string>();
    for (const r of rows.rows) {
      if (done.has(r.item)) continue;
      done.add(r.item);
      if (version === null || !this.prices.imported(r.item, version) || !this.prices.inForce(r.item, at)) continue;
      if (this.prices.line(r.item, version).price !== BigInt(r.price)) continue;
      const line = { price: BigInt(r.price), cost: BigInt(r.cost) };
      out.push({ item: r.item, version: r.version, validFrom: r.valid_from, per: BigInt(r.per_units), price: planPrice(r.item, line, margins), cost: line.cost, provider: r.provider, freshUntil: r.fresh_until, detail: r.detail });
    }
    return out;
  }

  private async sub(subAccountId: string, accountId?: string, tx?: Tx): Promise<SubInfo> {
    const a = accountId ?? (await this.ownerOf(subAccountId));
    const key = `${a}/${subAccountId}`;
    const hit = this.subs.get(key);
    if (hit) return hit;
    type SubRow = { id: string; kind: RowKind; account_id: string; ledger: string };
    const sql = `select id, kind, account_id, ledger from wallet.balance_row where account_id = $1 and sub_account_id = $2`;
    const r = { rows: tx ? await tx.q<SubRow>(sql, [a, subAccountId]) : (await this.pool.query<SubRow>(sql, [a, subAccountId])).rows };
    const slice = r.rows.find((x) => x.kind === 'slice');
    if (!slice) throw new WalletRefusal('not_found', `Sub-account ${subAccountId} has no Wallet`);
    const sw = r.rows.find((x) => x.kind === 'sub_wallet');
    const info: SubInfo = {
      accountId: slice.account_id,
      subAccountId,
      sliceRow: slice.id,
      subRow: sw?.id ?? null,
      rebill: !!sw,
      ledger: sw?.ledger ?? null,
    };
    this.subs.set(key, info);
    return info;
  }

  private async ownerOf(subAccountId: string): Promise<string> {
    const hit = this.owners.get(subAccountId);
    if (hit) return hit;
    const r = await this.pool.query<{ a: string | null }>(
      `select coalesce((select account_id from public.sub_accounts where id = $1),
                       (select account_id from wallet.balance_row where kind = 'slice' and sub_account_id = $1 order by account_id limit 1))::text as a`,
      [subAccountId],
    );
    const a = r.rows[0]?.a ?? null;
    if (a === null) throw new WalletRefusal('not_found', `Sub-account ${subAccountId} has no Wallet`);
    this.owners.set(subAccountId, a);
    return a;
  }

  private async account(accountId: string): Promise<AccountInfo> {
    const hit = this.accts.get(accountId);
    if (hit) return hit;
    const r = await this.pool.query<{ id: string }>(`select id from wallet.balance_row where account_id = $1 and kind = 'account'`, [accountId]);
    const row = r.rows[0];
    if (!row) throw new WalletRefusal('not_found', `Account ${accountId} has no Wallet`);
    const cur = await this.pool.query<{ ledger: string }>(
      `select ledger from wallet.ledger_account where account_id = $1 and type = 'payment_account' limit 1`,
      [accountId],
    );
    const ledger = cur.rows[0]?.ledger ?? null;
    const info: AccountInfo = { accountId, row: row.id, currency: ledger ? ledger.slice(accountId.length + 1) : null };
    this.accts.set(accountId, info);
    return info;
  }

  async opening(ledger: string, accountCode: string, amount: Millionths, o: { lastSpendAt?: Date } = {}): Promise<void> {
    if (!this.cfg.fixtures) throw new Error('opening balances are test fixtures; this Wallet does not allow them');
    await this.accounts.ensure(this.pool, { code: code.fixture(ledger), ledger, type: 'fixture', liabilityHolder: 'ours' });
    await withTx(this.pool, async (tx) => {
      const now = this.now().toISOString();
      if (amount !== 0n) {
        await post(
          tx,
          this.accounts,
          {
            opKey: `opening:${accountCode}`,
            ledger,
            kind: 'opening',
            debit: amount > 0n ? code.fixture(ledger) : accountCode,
            credit: amount > 0n ? accountCode : code.fixture(ledger),
            amount: amount > 0n ? amount : -amount,
          },
          now,
        );
      }
      const id = await this.accounts.id(tx, accountCode);
      await tx.q(
        `update wallet.balance_row set available = available + $2, cause = 'opening', paused = paused or available + $2 < 0 and kind = 'account'
         where available_account_id = $1`,
        [id, s(amount)],
      );
      if (o.lastSpendAt) await tx.q(`update wallet.balance_row set last_spend_at = $2 where available_account_id = $1`, [id, o.lastSpendAt]);
    });
  }

  private rowOf(c: string): { row: string; kind: RowKind; col: 'available' | 'reserved' } | null {
    const w = /^([0-9a-f-]{36}):wallet$/.exec(c);
    if (w?.[1]) {
      const a = this.accts.get(w[1]);
      if (!a) throw new Error(`Account ${w[1]} is not loaded`);
      return { row: a.row, kind: 'account', col: 'available' };
    }
    const m = /^([0-9a-f-]{36})\/([0-9a-f-]{36}):(slice|held|cw|cw-held)$/.exec(c);
    if (!m?.[1] || !m[2]) return null;
    const info = this.subs.get(`${m[1]}/${m[2]}`);
    if (!info) throw new Error(`Sub-account ${m[2]} of Account ${m[1]} is not loaded`);
    if (m[3] === 'slice') return { row: info.sliceRow, kind: 'slice', col: 'available' };
    if (m[3] === 'held') return { row: info.sliceRow, kind: 'slice', col: 'reserved' };
    if (!info.subRow) throw new Error(`Sub-account ${m[2]} has no Sub-account Wallet`);
    if (m[3] === 'cw') return { row: info.subRow, kind: 'sub_wallet', col: 'available' };
    return { row: info.subRow, kind: 'sub_wallet', col: 'reserved' };
  }

  private movesOf(group: Group, index: number): Move[] {
    const byRow = new Map<string, { kind: RowKind; avail: bigint; res: bigint }>();
    const add = (c: string, x: bigint) => {
      const r = this.rowOf(c);
      if (!r) return;
      const e = byRow.get(r.row) ?? { kind: r.kind, avail: 0n, res: 0n };
      if (r.col === 'available') e.avail += x;
      else e.res += x;
      byRow.set(r.row, e);
    };
    for (const l of group.lines) {
      add(l.debit, -l.amount);
      add(l.credit, l.amount);
    }
    const rank: Record<RowKind, number> = { account: 0, slice: 1, sub_wallet: 2 };
    return [...byRow.entries()]
      .filter(([, d]) => d.avail !== 0n || d.res !== 0n)
      .sort(([, x], [, y]) => rank[x.kind] - rank[y.kind])
      .map(([row, d]) => ({ group: index, row, avail: d.avail, res: d.res, limit: d.avail < 0n ? group.limit(d.kind, row) : null, cause: group.cause }));
  }

  private async applyGroups(tx: Tx, groups: Group[]): Promise<{ ok: boolean; failedRow: string | null; failedAvailable: bigint | null }[]> {
    const moves = groups.flatMap((g, i) => this.movesOf(g, i));
    const out = groups.map(() => ({ ok: true, failedRow: null as string | null, failedAvailable: null as bigint | null }));
    if (moves.length === 0) return out;
    const r = await tx.q<{ grp: number; ok: boolean; failed_row: string | null; failed_available: string | null }>(
      `select grp, ok, failed_row, failed_available::text from wallet.apply_moves($1::int[], $2::uuid[], $3::bigint[], $4::bigint[], $5::bigint[], $6::text[], $7)`,
      [
        moves.map((m) => m.group),
        moves.map((m) => m.row),
        moves.map((m) => s(m.avail)),
        moves.map((m) => s(m.res)),
        moves.map((m) => (m.limit === null ? null : s(m.limit))),
        moves.map((m) => m.cause),
        this.now(),
      ],
    );
    for (const x of r) {
      out[x.grp] = { ok: x.ok, failedRow: x.failed_row, failedAvailable: x.failed_available === null ? null : BigInt(x.failed_available) };
    }
    return out;
  }

  private async writeLines(tx: Tx, accountId: string, subAccountId: string, lines: LineSpec[]): Promise<void> {
    if (lines.length === 0) return;
    const ids: string[] = [];
    const debits: string[] = [];
    const credits: string[] = [];
    const accounts = await this.accounts.ensureMany(
      tx,
      lines.flatMap((l) => l.credit === code.rebill(accountId, l.item ?? '')
        ? [{ code: l.credit, ledger: l.ledger, type: 'rebill', accountId, liabilityHolder: 'agency' }]
        : []),
      lines.flatMap((l) => [l.debit, l.credit]),
    );
    for (const l of lines) {
      ids.push(uuidv7());
      const debit = accounts.get(l.debit);
      const credit = accounts.get(l.credit);
      if (!debit || !credit) throw new Error('Could not load all ledger accounts');
      debits.push(debit.id);
      credits.push(credit.id);
    }
    await tx.q(
      `insert into wallet.line (id, ledger, account_id, sub_account_id, kind, item, debit_account_id, credit_account_id, amount, op_id, applied_at)
       select id, lg, $1, $2, k, it, dr, cr, amt, op, $3
         from unnest($4::uuid[], $5::text[], $6::text[], $7::text[], $8::uuid[], $9::uuid[], $10::bigint[], $11::text[])
           as t(id, lg, k, it, dr, cr, amt, op)`,
      [
        accountId, subAccountId, this.now(), ids,
        lines.map((l) => l.ledger), lines.map((l) => l.kind), lines.map((l) => l.item), debits, credits,
        lines.map((l) => s(l.amount)), lines.map((l) => l.opId),
      ],
    );
  }

  private async lockSub(tx: Tx, info: SubInfo, sliceOnly = false): Promise<void> {
    const both = !!info.subRow && !sliceOnly;
    tx.touch('slice', info.subAccountId);
    if (both) tx.touch('sub_wallet', info.subAccountId);
    await tx.q(
      `select id from wallet.balance_row where id = any($1::uuid[]) order by case kind when 'slice' then 0 else 1 end for update`,
      [both && info.subRow ? [info.sliceRow, info.subRow] : [info.sliceRow]],
    );
  }

  private async lockAccount(tx: Tx, a: AccountInfo): Promise<{ available: bigint; paused: boolean }> {
    tx.touch('account', a.accountId);
    const r = await tx.one<{ available: string; paused: boolean }>(
      `select available::text, paused from wallet.balance_row where id = $1 for update`,
      [a.row],
    );
    return { available: BigInt(r.available), paused: r.paused };
  }

  private async postNow(tx: Tx, items: { p: Posting; limit?: bigint | null; cause?: string }[]): Promise<boolean> {
    const now = this.now().toISOString();
    const groups: Group[] = [];
    for (const { p, limit, cause } of items) {
      const r = await post(tx, this.accounts, p, now);
      if (!r.fresh) continue;
      groups.push({
        cause: cause ?? p.kind,
        limit: () => limit ?? null,
        lines: [{ ledger: p.ledger, kind: p.kind, item: p.item ?? null, debit: p.debit, credit: p.credit, amount: p.amount, opId: p.opKey }],
      });
    }
    const res = await this.applyGroups(tx, groups);
    const bad = res.findIndex((x) => !x.ok);
    if (bad >= 0) throw new Error(`wallet: the database refused a posting (${groups[bad]?.cause ?? '?'})`);
    return groups.length > 0;
  }

  private async alert(tx: Tx | null, kind: string, accountId: string | null, subAccountId: string | null, detail: Record<string, string>): Promise<void> {
    const args = [uuidv7(), kind, accountId, subAccountId, JSON.stringify(detail), this.now()];
    const sql = `insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at) values ($1, $2, $3, $4, $5, $6)`;
    if (tx) await tx.q(sql, args);
    else await this.pool.query(sql, args);
  }

  private sliceOp(info: SubInfo, op: SliceOp): Promise<SliceOpResult> {
    return this.batcher.run(`${info.accountId}/${info.subAccountId}`, { wallet: this, op });
  }

  async applyOps(lane: string, ops: SliceOp[]): Promise<SliceOpResult[]> {
    const [accountId = '', subAccountId = ''] = lane.split('/');
    const info = await this.sub(subAccountId, accountId);
    await this.account(info.accountId);
    await this.loadRate(info);
    const margins = await this.marginsFor(info.accountId);
    const deferred: boolean[] = [];
    const res = await withTx(this.pool, async (tx) => {
      deferred.length = 0;
      return this.applySliceOps(tx, info, ops, deferred, margins);
    });
    if (deferred.some(Boolean)) {
      const owed = await this.pool.query<{ t: string }>(
        `select coalesce(sum(slice_amount), 0)::text as t from wallet.deferred_charge where account_id = $1 and sub_account_id = $2 and applied_at is null`,
        [info.accountId, subAccountId],
      );
      await this.refill(info.accountId, subAccountId, BigInt(owed.rows[0]?.t ?? '0'));
      await this.applyDeferred(subAccountId, info.accountId);
      await this.clearArrears(null, { accountId: info.accountId, subAccountId });
    }
    return res;
  }

  private async applySliceOps(tx: Tx, info: SubInfo, ops: SliceOp[], deferredOut: boolean[], margins: PlanMargins | null): Promise<SliceOpResult[]> {
    const a = info.accountId;
    const sub = info.subAccountId;
    const now = this.now();
    const out: (SliceOpResult | null)[] = ops.map(() => null);
    const terms = await this.rebillTerms(info, tx);
    const termNow = (item: string) => this.termFor(info, terms, item);

    const touched = new Set<string>();
    for (const op of ops) {
      if (op.kind === 'extend') touched.add(op.reservationId);
      if (op.kind === 'settle' && op.u.reservationId) touched.add(op.u.reservationId);
    }
    const rids = [...touched].sort();
    for (const id of rids) tx.touch('operation', id);
    const locked = rids.length
      ? await tx.q<OpenReservation>(
          `select id, op_id, state, item, price_version, priced_at, slice_amount::text, sub_amount::text, unit_slice::text, unit_sub::text,
                  is_batch, members_open, uses_floor, extensions, rebill, rebill_bps, rebill_per_usd_n::text, rebill_per_usd_d::text
             from wallet.reservation where id = any($1::uuid[]) and sub_account_id = $2 and account_id = $3 order by id for update`,
          [rids, sub, a],
        )
      : [];
    const resv = new Map(locked.map((r) => [r.id, r]));

    const reserveOps = ops.flatMap((o) => (o.kind === 'reserve' ? [o.req.opId] : []));
    const usages = ops.flatMap((o) => (o.kind === 'settle' || o.kind === 'charge' ? [o.u] : []));
    const madeRows = reserveOps.length
      ? await tx.q<{ id: string; op_id: string; units: string; slice_amount: string; sub_amount: string }>(
          `select id, op_id, units::text, slice_amount::text, sub_amount::text from wallet.reservation where sub_account_id = $1 and op_id = any($2::text[])`,
          [sub, reserveOps],
        )
      : [];
    const made = new Map(madeRows.map((r) => [r.op_id, r]));
    const seen = new Set<string>();
    if (usages.length) {
      const refs = usages.filter((u) => u.providerRef);
      const dupes = await tx.q<{ op_id: string; provider: string; provider_ref: string | null }>(
        `select op_id, provider, provider_ref from wallet.usage_event where sub_account_id = $1 and op_id = any($2::text[])
         union
         select u.op_id, u.provider, u.provider_ref from unnest($3::text[], $4::text[]) as t(p, r)
           join wallet.usage_event u on u.provider = t.p and u.provider_ref = t.r`,
        [sub, usages.map((u) => u.opId), refs.map((u) => u.provider), refs.map((u) => u.providerRef)],
      );
      for (const d of dupes) {
        seen.add(`op:${d.op_id}`);
        if (d.provider_ref) seen.add(`ref:${d.provider}:${d.provider_ref}`);
      }
    }
    const isDup = (u: UsageReport) => seen.has(`op:${u.opId}`) || (!!u.providerRef && seen.has(`ref:${u.provider}:${u.providerRef}`));
    const markSeen = (u: UsageReport) => {
      seen.add(`op:${u.opId}`);
      if (u.providerRef) seen.add(`ref:${u.provider}:${u.providerRef}`);
    };
    const memberOps = usages.filter((u) => u.reservationId).map((u) => u.opId);
    const permitRows = memberOps.length
      ? await tx.q<{ op_id: string; reservation_id: string; status: string }>(
          `select op_id, reservation_id, status from wallet.permit where sub_account_id = $1 and op_id = any($2::text[])`,
          [sub, memberOps],
        )
      : [];
    const permits = new Map(permitRows.map((p) => [p.op_id, p]));

    await this.lockSub(tx, info);
    if (usages.some((u) => kindOf(u.item) === 'numbers')) await this.clearArrears(tx, { accountId: a, subAccountId: sub });

    const sl = code.slice(a, sub);
    const hd = code.held(a, sub);
    const cw = code.cw(a, sub);
    const ch = code.cwHeld(a, sub);
    const ledger = info.ledger ?? '';
    const groups: Group[] = [];
    type After = (ok: boolean, failedRow: string | null, failedAvailable: bigint | null) => void;
    const after: After[] = [];
    const add = (g: Group, then: After) => {
      groups.push(g);
      after.push(then);
    };
    const noLimit = () => null;
    const holds = ops.some((o) => o.kind === 'reserve' || o.kind === 'extend');
    const owed = holds
      ? BigInt((await tx.one<{ t: string }>(`select coalesce(sum(slice_amount), 0)::text as t from wallet.deferred_charge where account_id = $1 and sub_account_id = $2 and applied_at is null`, [a, sub])).t)
      : 0n;
    const holdLimit = (useFloor: boolean): ((kind: RowKind, rowId: string) => bigint | null) => {
      const base = this.reserveLimit(useFloor);
      return (kind, rowId) => {
        const limit = base(kind, rowId);
        return limit === null || kind !== 'slice' ? limit : limit + owed;
      };
    };
    const short = (failedRow: string | null, failedAvail: bigint | null, sliceAmount: bigint, useFloor: boolean): Short => {
      const r = this.shortOf(info, failedRow, failedAvail, sliceAmount, useFloor);
      return r.short === 'slice' && owed > 0n ? { ...r, required: r.required + owed, owed } : r;
    };

    type UsageRow = { u: UsageReport; reservationId: string | null; item: string; version: number; outcome: string; over: bigint };
    const usageRows: UsageRow[] = [];
    const deferredRows: { u: UsageReport; lines: LineSpec[]; amount: bigint }[] = [];
    const resUpdates = new Map<string, { dSlice: bigint; dSub: bigint; dMembers: number; state: string | null; extensions: number | null; dUnits: bigint }>();
    const upd = (rid: string) => {
      let x = resUpdates.get(rid);
      if (!x) {
        x = { dSlice: 0n, dSub: 0n, dMembers: 0, state: null, extensions: null, dUnits: 0n };
        resUpdates.set(rid, x);
      }
      return x;
    };
    const permitUpdates: { opId: string; status: string; ref: string | null }[] = [];
    let spent = 0n;

    const chargeLines = (u: UsageReport, item: string, version: number, pricedAt: Date, skipSlice: bigint, skipSub: bigint, term: RebillTerm | null) => {
      const ours: LineSpec[] = [];
      const theirs: LineSpec[] = [];
      const cost: LineSpec[] = [];
      let remSlice = skipSlice;
      let remSub = skipSub;
      for (const b of billedItems(item, u.quantity, u.quantityOut ?? 0n)) {
        const price = this.prices.ours(b.item, b.units, version, margins);
        const fromHeld = min(price, remSlice);
        remSlice -= fromHeld;
        if (price - fromHeld > 0n) ours.push({ ledger: USD, kind: 'charge', item: b.item, debit: sl, credit: code.usage(b.item), amount: price - fromHeld, opId: u.opId });
        if (fromHeld > 0n) ours.push({ ledger: USD, kind: 'settle', item: b.item, debit: hd, credit: code.usage(b.item), amount: fromHeld, opId: u.opId });
        const provider = this.prices.provider(b.item, version);
        const c = this.prices.cost(b.item, b.units, version);
        if (c > 0n) cost.push({ ledger: USD, kind: 'cost', item: null, debit: code.cost(provider), credit: code.owed(provider), amount: c, opId: u.opId });
        if (term !== null && info.subRow) {
          const priced = this.prices.theirPrice(a, term, b.item, b.units, version, pricedAt, margins);
          if (priced === null && term !== 'account-price' && term.perUsd === null) {
            rateMissing.add(u.opId);
            continue;
          }
          const theirPrice = priced ?? remSub;
          const fromSubHeld = min(theirPrice, remSub);
          remSub -= fromSubHeld;
          if (theirPrice - fromSubHeld > 0n) theirs.push({ ledger, kind: 'charge', item: b.item, debit: cw, credit: code.rebill(a, b.item), amount: theirPrice - fromSubHeld, opId: u.opId });
          if (fromSubHeld > 0n) theirs.push({ ledger, kind: 'settle', item: b.item, debit: ch, credit: code.rebill(a, b.item), amount: fromSubHeld, opId: u.opId });
        }
      }
      return { ours, theirs, cost, usedSlice: skipSlice - remSlice, usedSub: skipSub - remSub };
    };

    const rateMissing = new Set<string>();

    const feeRows = new Set<'slice' | 'sub_wallet'>();
    const feeCharged = (item: string, ours: readonly LineSpec[], theirs: readonly LineSpec[]) => {
      if (kindOf(item) !== 'numbers') return;
      if (ours.length > 0) feeRows.add('slice');
      if (theirs.length > 0) feeRows.add('sub_wallet');
    };

    const chargeAfter = (u: UsageReport, item: string, version: number, pricedAt: Date, i: number, outcome: 'charged' | 'charged_late', term: RebillTerm | null) => {
      const c = chargeLines(u, item, version, pricedAt, 0n, 0n, term);
      feeCharged(item, c.ours, c.theirs);
      const row: UsageRow = { u, reservationId: u.reservationId ?? null, item, version, outcome, over: 0n };
      usageRows.push(row);
      add({ lines: c.cost, cause: 'cost', limit: noLimit }, () => undefined);
      add({ lines: c.theirs, cause: 'charge', limit: noLimit }, () => undefined);
      const amount = c.ours.reduce((t, l) => t + l.amount, 0n);
      add({ lines: c.ours, cause: 'charge', limit: (k, rowId) => (k === 'slice' ? this.inboundLimitOf(rowId) : null) }, (ok) => {
        if (ok) {
          spent += amount;
          out[i] = outcome;
        } else {
          row.outcome = 'deferred';
          deferredRows.push({ u, lines: c.ours, amount });
          deferredOut.push(true);
          out[i] = 'deferred';
        }
      });
    };

    ops.forEach((op, i) => {
      if (op.kind !== 'settle') return;
      const u = op.u;
      if (isDup(u)) {
        out[i] = 'replay';
        return;
      }
      markSeen(u);
      const rid = u.reservationId ?? null;
      const r = rid ? resv.get(rid) : undefined;
      const x0 = rid ? resUpdates.get(rid) : undefined;
      const permit = permits.get(u.opId);
      const permitOpen = !permit || permit.status === 'queued' || permit.status === 'attempted';
      const open =
        !!r && OPEN.has(r.state) && !x0?.state && permitOpen && (!r.is_batch || r.members_open + (x0?.dMembers ?? 0) > 0);
      if (!r || !open) {
        const when = u.happenedAt ?? now;
        chargeAfter(u, r ? routedItem(r.item, u.item) : u.item, this.prices.versionAt(when), when, i, 'charged_late', r ? termOfReservation(r) : termNow(u.item));
        return;
      }
      const held = r.is_batch ? BigInt(r.unit_slice) : BigInt(r.slice_amount) + (x0?.dSlice ?? 0n);
      const subHeld = r.is_batch ? BigInt(r.unit_sub) : BigInt(r.sub_amount) + (x0?.dSub ?? 0n);
      const usedItem = routedItem(r.item, u.item);
      const usedVersion = billedItems(usedItem, 1n, 1n).every((b) => this.prices.prices(b.item, r.price_version)) ? r.price_version : this.prices.versionAt(u.happenedAt ?? now);
      const c = chargeLines(u, usedItem, usedVersion, r.priced_at, held, subHeld, termOfReservation(r));
      const settleOurs = c.ours.filter((l) => l.kind === 'settle');
      const overOurs = c.ours.filter((l) => l.kind === 'charge');
      const settleTheirs = c.theirs.filter((l) => l.kind === 'settle');
      const overTheirs = c.theirs.filter((l) => l.kind === 'charge');
      const release: LineSpec[] = [];
      if (held - c.usedSlice > 0n) release.push({ ledger: USD, kind: 'release', item: r.item, debit: hd, credit: sl, amount: held - c.usedSlice, opId: u.opId });
      if (subHeld - c.usedSub > 0n) release.push({ ledger, kind: 'release', item: r.item, debit: ch, credit: cw, amount: subHeld - c.usedSub, opId: u.opId });
      const x = upd(r.id);
      x.dSlice -= held;
      x.dSub -= subHeld;
      if (r.is_batch) {
        x.dMembers -= 1;
        if (r.members_open + x.dMembers === 0) x.state = 'settled';
      } else {
        x.state = 'settled';
        x.dMembers -= r.members_open;
      }
      const over = overOurs.reduce((t, l) => t + l.amount, 0n);
      const outcome = u.quantity + (u.quantityOut ?? 0n) > 0n ? 'settled' : 'released';
      usageRows.push({ u, reservationId: r.id, item: usedItem, version: usedVersion, outcome, over });
      permitUpdates.push({ opId: r.is_batch ? u.opId : r.op_id, status: outcome === 'settled' ? 'settled' : 'released', ref: u.providerRef });
      add({ lines: [...settleOurs, ...settleTheirs, ...release, ...c.cost], cause: 'settle', limit: noLimit }, () => {
        out[i] = outcome === 'settled' ? 'settled' : 'released';
      });
      feeCharged(r.item, overOurs, overTheirs);
      if (overTheirs.length) add({ lines: overTheirs, cause: 'charge', limit: noLimit }, () => undefined);
      if (over > 0n) {
        add({ lines: overOurs, cause: 'charge', limit: (k, rowId) => (k === 'slice' ? this.inboundLimitOf(rowId) : null) }, (ok) => {
          if (!ok) {
            deferredRows.push({ u, lines: overOurs, amount: over });
            deferredOut.push(true);
          }
        });
      }
    });

    ops.forEach((op, i) => {
      if (op.kind !== 'charge') return;
      const u = op.u;
      if (isDup(u)) {
        out[i] = 'replay';
        return;
      }
      markSeen(u);
      const when = u.happenedAt ?? now;
      chargeAfter(u, u.item, this.prices.versionAt(when), when, i, 'charged', termNow(u.item));
    });

    ops.forEach((op, i) => {
      if (op.kind !== 'extend') return;
      const r = resv.get(op.reservationId);
      const x0 = resUpdates.get(op.reservationId);
      if (!r || !OPEN.has(r.state) || x0?.state) {
        out[i] = 'closed';
        return;
      }
      const n = x0?.extensions ?? r.extensions;
      if (n >= op.n) {
        out[i] = 'extended';
        return;
      }
      if (n !== op.n - 1) {
        out[i] = 'closed';
        return;
      }
      const term = info.subRow ? termOfReservation(r) : null;
      const e = this.prices.estimate({ accountId: a, item: r.item, units: op.units, version: r.price_version, at: r.priced_at, rebill: term, margins }, this.cfg.ai);
      const lines: LineSpec[] = [{ ledger: USD, kind: 'reserve', item: r.item, debit: sl, credit: hd, amount: e.slice, opId: `${r.id}:ext:${op.n}` }];
      if (term !== null && e.sub > 0n) lines.push({ ledger, kind: 'reserve', item: r.item, debit: cw, credit: ch, amount: e.sub, opId: `${r.id}:ext:${op.n}` });
      const lim = holdLimit(r.uses_floor);
      add({ lines: lines.filter((l) => l.amount > 0n), cause: r.uses_floor ? 'reserve-floor' : 'reserve', limit: lim }, (ok, failedRow, failedAvail) => {
        if (!ok) {
          out[i] = short(failedRow, failedAvail, e.slice, r.uses_floor);
          return;
        }
        const x = upd(r.id);
        x.dSlice += e.slice;
        x.dSub += e.sub;
        x.extensions = op.n;
        x.dUnits += op.units;
        spent += e.slice;
        out[i] = 'extended';
      });
    });

    const version = this.prices.versionAt(now);
    const created: { i: number; req: ReserveRequest; id: string; slice: bigint; sub: bigint; term: RebillTerm | null }[] = [];
    const pendingOps = new Set<string>();
    ops.forEach((op, i) => {
      if (op.kind !== 'reserve') return;
      const req = op.req;
      const prior = made.get(req.opId);
      if (prior) {
        out[i] = { status: 'replay', reservationId: prior.id, units: BigInt(prior.units), amount: BigInt(prior.slice_amount), subAmount: BigInt(prior.sub_amount), refills: 0 };
        return;
      }
      if (pendingOps.has(req.opId)) return;
      pendingOps.add(req.opId);
      if (!this.holdable(req.item, now)) {
        out[i] = { status: 'refused', reason: 'unpriced', refills: 0 };
        return;
      }
      const term = termNow(req.item);
      if (term !== null && term !== 'account-price' && term.perUsd === null) {
        out[i] = { status: 'refused', reason: 'unpriced', refills: 0 };
        return;
      }
      const e = this.prices.estimate({ accountId: a, item: req.item, units: req.units, version, at: now, rebill: term, margins }, this.cfg.ai);
      const id = uuidv7(now.getTime());
      const lines: LineSpec[] = [{ ledger: USD, kind: 'reserve', item: req.item, debit: sl, credit: hd, amount: e.slice, opId: req.opId }];
      if (term !== null) lines.push({ ledger, kind: 'reserve', item: req.item, debit: cw, credit: ch, amount: e.sub, opId: req.opId });
      const floor = !!req.useFloor;
      add({ lines: lines.filter((l) => l.amount > 0n), cause: floor ? 'reserve-floor' : 'reserve', limit: holdLimit(floor) }, (ok, failedRow, failedAvail) => {
        if (!ok) {
          out[i] = short(failedRow, failedAvail, e.slice, floor);
          return;
        }
        spent += e.slice;
        created.push({ i, req, id, slice: e.slice, sub: e.sub, term });
        out[i] = { status: 'reserved', reservationId: id, units: req.units, amount: e.slice, subAmount: e.sub, refills: 0 };
      });
    });

    const results = await this.applyGroups(tx, groups);
    results.forEach((r, g) => after[g]?.(r.ok, r.failedRow, r.failedAvailable));
    await this.faults.afterSliceMoves?.(sub);
    const lines = groups.flatMap((g, k) => (results[k]?.ok ? g.lines : []));

    const deadline = new Date(now.getTime() + this.cfg.deadlineMs);
    const holdUntil = (req: ReserveRequest) => new Date(now.getTime() + (req.holdDays === undefined ? this.cfg.longestHoldMs : req.holdDays * 86_400_000));
    if (created.length) {
      const ins = await tx.q<{ op_id: string }>(
        `insert into wallet.reservation (id, account_id, sub_account_id, op_id, rebill, rebill_bps, rebill_per_usd_n, rebill_per_usd_d, item, price_version, priced_at, units, slice_amount, sub_amount,
           unit_slice, unit_sub, is_batch, members_open, uses_floor, state, deadline, hold_until, created_at)
         select id, $1, $2, op, rb, bps, pn, pd, item, $3, $4, units, amt, subamt, amt, subamt, false, 1, fl, 'held', $5, hu, $4
           from unnest($6::uuid[], $7::text[], $8::text[], $9::bigint[], $10::bigint[], $11::bigint[], $12::boolean[], $13::boolean[], $14::int[], $15::timestamptz[], $16::bigint[], $17::bigint[])
             as t(id, op, item, units, amt, subamt, fl, rb, bps, hu, pn, pd)
         on conflict (sub_account_id, op_id) do nothing returning op_id`,
        [
          a, sub, version, now, deadline,
          created.map((c) => c.id), created.map((c) => c.req.opId), created.map((c) => c.req.item), created.map((c) => s(c.req.units)),
          created.map((c) => s(c.slice)), created.map((c) => s(c.sub)), created.map((c) => !!c.req.useFloor),
          created.map((c) => c.term !== null), created.map((c) => (c.term !== null && c.term !== 'account-price' ? c.term.markupBps : null)),
          created.map((c) => holdUntil(c.req)),
          created.map((c) => rateOf(c.term)?.n.toString() ?? null), created.map((c) => rateOf(c.term)?.d.toString() ?? null),
        ],
      );
      if (ins.length !== created.length) throw new RetryableAbort('a concurrent copy of a reservation won; retrying');
      await tx.q(
        `insert into wallet.permit (id, reservation_id, account_id, sub_account_id, op_id, status, created_at)
         select pid, rid, $1, $2, op, 'queued', $3 from unnest($4::uuid[], $5::uuid[], $6::text[]) as t(pid, rid, op)`,
        [a, sub, now, created.map(() => uuidv7()), created.map((c) => c.id), created.map((c) => c.req.opId)],
      );
    }
    ops.forEach((op, i) => {
      if (op.kind !== 'reserve' || out[i] !== null) return;
      const first = ops.findIndex((o) => o.kind === 'reserve' && o.req.opId === op.req.opId);
      const r = out[first];
      out[i] = r && typeof r === 'object' && 'status' in r && r.status === 'reserved' ? { ...r, status: 'replay' } : (r ?? 'closed');
    });
    if (resUpdates.size) {
      const ru = [...resUpdates.entries()];
      await tx.q(
        `update wallet.reservation r
            set slice_amount = r.slice_amount + v.ds, sub_amount = r.sub_amount + v.dw, members_open = r.members_open + v.dm,
                state = coalesce(v.st, r.state), closed_at = case when v.st is not null then $1::timestamptz else r.closed_at end,
                extensions = coalesce(v.n, r.extensions), units = r.units + v.du
           from unnest($2::uuid[], $3::bigint[], $4::bigint[], $5::int[], $6::text[], $7::int[], $8::bigint[]) as v(id, ds, dw, dm, st, n, du)
          where r.id = v.id`,
        [
          now, ru.map(([id]) => id), ru.map(([, x]) => s(x.dSlice)), ru.map(([, x]) => s(x.dSub)), ru.map(([, x]) => x.dMembers),
          ru.map(([, x]) => x.state), ru.map(([, x]) => x.extensions), ru.map(([, x]) => s(x.dUnits)),
        ],
      );
    }
    if (permitUpdates.length) {
      await tx.q(
        `update wallet.permit p set status = v.st, provider_ref = coalesce(p.provider_ref, v.ref)
           from unnest($2::text[], $3::text[], $4::text[]) as v(op, st, ref)
          where p.sub_account_id = $1 and p.op_id = v.op`,
        [sub, permitUpdates.map((p) => p.opId), permitUpdates.map((p) => p.status), permitUpdates.map((p) => p.ref)],
      );
    }
    if (usageRows.length) {
      const ids = usageRows.map(() => uuidv7());
      const ins = await tx.q<{ id: string }>(
        `insert into wallet.usage_event (id, account_id, sub_account_id, op_id, provider, provider_ref, reservation_id, direction, item, price_version,
           quantity, quantity_out, outcome, over_estimate, service_location, jurisdiction, happened_at, created_at)
         select id, $1, $2, op, prov, ref, rid, dir, item, ver, q, qo, oc, ov, loc, jur, hap, $3
           from unnest($4::uuid[], $5::text[], $6::text[], $7::text[], $8::uuid[], $9::text[], $10::text[], $11::int[], $12::bigint[], $13::bigint[],
                       $14::text[], $15::bigint[], $16::text[], $17::text[], $18::timestamptz[])
             as t(id, op, prov, ref, rid, dir, item, ver, q, qo, oc, ov, loc, jur, hap)
         on conflict do nothing returning id`,
        [
          a, sub, now, ids,
          usageRows.map((x) => x.u.opId), usageRows.map((x) => x.u.provider), usageRows.map((x) => x.u.providerRef), usageRows.map((x) => x.reservationId),
          usageRows.map((x) => x.u.direction ?? 'outbound'), usageRows.map((x) => x.item), usageRows.map((x) => x.version),
          usageRows.map((x) => s(x.u.quantity)), usageRows.map((x) => s(x.u.quantityOut ?? 0n)), usageRows.map((x) => x.outcome),
          usageRows.map((x) => s(x.over)), usageRows.map((x) => x.u.serviceLocation ?? null), usageRows.map((x) => x.u.jurisdiction ?? null),
          usageRows.map((x) => x.u.happenedAt ?? now),
        ],
      );
      if (ins.length !== usageRows.length) throw new RetryableAbort('a concurrent copy of a usage event won; retrying');
      const byOp = new Map(usageRows.map((x, k) => [x.u.opId, ids[k] ?? '']));
      for (const d of deferredRows) {
        await tx.q(
          `insert into wallet.deferred_charge (usage_event_id, account_id, sub_account_id, slice_amount, lines, created_at) values ($1, $2, $3, $4, $5, $6)`,
          [byOp.get(d.u.opId), a, sub, s(d.amount), JSON.stringify(d.lines.map((l) => ({ ...l, amount: s(l.amount) }))), now],
        );
      }
      for (const x of usageRows) {
        if (x.over > 0n) await this.alert(tx, 'usage_over_estimate', a, sub, { op: x.u.opId, over: s(x.over) });
      }
      for (const op of rateMissing) await this.alert(tx, 'rebill_rate_missing', a, sub, { op, currency: this.currencyOf(info) ?? '' });
      if (feeRows.size > 0) {
        await this.markArrears(tx, a, sub, now, [...feeRows]);
        deferredOut.push(true);
      }
    }
    await this.writeLines(tx, a, sub, lines);
    if (spent > 0n) {
      await tx.q(
        `update wallet.balance_row
            set spend_rate = (spend_rate * exp(-greatest(0, extract(epoch from ($2::timestamptz - coalesce(last_spend_at, $2::timestamptz)))) / 60.0))::bigint + $3,
                last_spend_at = greatest(coalesce(last_spend_at, $2::timestamptz), $2::timestamptz)
          where id = $1`,
        [info.sliceRow, now, s(spent)],
      );
    }
    return out.map((r) => r ?? 'closed');
  }

  private readonly inboundLimits = new Map<string, bigint>();
  private inboundLimitOf(rowId: string): bigint {
    const v = this.inboundLimits.get(rowId);
    if (v === undefined) throw new Error(`no inbound limit loaded for row ${rowId}`);
    return v;
  }
  private floors = new Map<string, bigint>();
  private reserveLimit(useFloor: boolean): (kind: RowKind, rowId: string) => bigint | null {
    return (_kind, rowId) => {
      if (!useFloor) return 0n;
      const f = this.floors.get(rowId);
      if (f === undefined) throw new Error(`no floor loaded for row ${rowId}`);
      return f;
    };
  }
  private async loadLimits(info: SubInfo): Promise<void> {
    if (this.floors.has(info.sliceRow)) return;
    const r = await this.pool.query<{ id: string; floor: string; inbound_limit: string }>(
      `select id, floor::text, inbound_limit::text from wallet.balance_row where account_id = $1 and sub_account_id = $2`,
      [info.accountId, info.subAccountId],
    );
    for (const x of r.rows) {
      this.floors.set(x.id, BigInt(x.floor));
      this.inboundLimits.set(x.id, BigInt(x.inbound_limit));
    }
  }

  private shortOf(info: SubInfo, failedRow: string | null, failedAvailable: bigint | null, sliceAmount: bigint, useFloor: boolean): Short {
    void failedAvailable;
    if (failedRow !== null && failedRow === info.subRow) return { short: 'sub', required: 0n };
    const floor = useFloor ? (this.floors.get(info.sliceRow) ?? 0n) : 0n;
    return { short: 'slice', required: sliceAmount + floor };
  }

  private async prepared(subAccountId: string, accountId?: string): Promise<SubInfo> {
    const info = await this.sub(subAccountId, accountId);
    await this.account(info.accountId);
    await this.loadLimits(info);
    return info;
  }

  async reserve(req: ReserveRequest): Promise<ReserveResult> {
    const info = await this.prepared(req.subAccountId, req.accountId);
    let refills = 0;
    for (let attempt = 0; ; attempt++) {
      const r = await this.sliceOp(info, { kind: 'reserve', req });
      if (!isShort(r)) {
        if (typeof r === 'object' && 'status' in r) return { ...r, refills };
        throw new Error(`unexpected reservation result ${String(r)}`);
      }
      if (r.short === 'sub') return { status: 'refused', reason: 'client_wallet_empty', refills };
      if (attempt >= 10) return { status: 'refused', reason: 'wallet_empty', refills };
      const moved = await this.refill(info.accountId, req.subAccountId, r.required);
      if (moved.moved > 0n) refills++;
      else if (!moved.covered) return { status: 'refused', reason: moved.paused ? 'account_paused' : 'wallet_empty', refills };
      if (r.owed !== undefined) await this.applyDeferred(req.subAccountId, info.accountId);
    }
  }

  holdable(item: string, at: Date = this.now()): boolean {
    return (TOKEN_ITEMS[item] ?? [item]).every((x) => this.prices.inForce(x, at));
  }

  async estimate(subAccountId: string, item: string, units: bigint): Promise<Millionths> {
    const info = await this.prepared(subAccountId);
    const margins = await this.marginsFor(info.accountId);
    const now = this.now();
    return this.prices.estimate({ accountId: info.accountId, item, units, version: this.prices.versionAt(now), at: now, rebill: null, margins }, this.cfg.ai).slice;
  }

  async usageCost(subAccountId: string, item: string, quantity: bigint, quantityOut = 0n): Promise<{ ours: Millionths; theirs: { amount: Millionths; currency: string } | null }> {
    const info = await this.prepared(subAccountId);
    await this.loadRate(info);
    const margins = await this.marginsFor(info.accountId);
    const now = this.now();
    const version = this.prices.versionAt(now);
    const term = this.termFor(info, await this.rebillTerms(info), item);
    let ours = 0n;
    let theirs: bigint | null = term === null ? null : 0n;
    for (const b of billedItems(item, quantity, quantityOut)) {
      ours += this.prices.ours(b.item, b.units, version, margins);
      const price = term === null ? null : this.prices.theirPrice(info.accountId, term, b.item, b.units, version, now, margins);
      theirs = theirs === null || price === null ? null : theirs + price;
    }
    const currency = theirs === null ? null : (await this.account(info.accountId)).currency;
    return { ours, theirs: theirs !== null && currency !== null ? { amount: theirs, currency } : null };
  }

  private async rebillTerms(info: SubInfo, tx?: Tx): Promise<RebillTerms> {
    if (!info.subRow) return new Map();
    return this.termsOf(info.accountId, info.subAccountId, tx);
  }

  async termsOf(accountId: string, subAccountId: string, tx?: Tx): Promise<RebillTerms> {
    type Row = { item: string; rebill: boolean; markup_bps: number | null; currency: string };
    const sql = `select item, rebill, markup_bps, currency from public.rebilling_terms($1, $2)`;
    const rows = tx ? await tx.q<Row>(sql, [accountId, subAccountId]) : (await this.pool.query<Row>(sql, [accountId, subAccountId])).rows;
    return new Map(rows.map((r) => [r.item, { rebill: r.rebill, markupBps: r.markup_bps, currency: r.currency }]));
  }

  async perUsd(currency: string): Promise<PerUsd | null> {
    const read = this.cfg.exchange;
    if (currency === USD || read === undefined) return { n: 1n, d: 1n };
    let rates: DayRates | undefined;
    try {
      rates = await read();
      if (lastRates.get(read)?.day !== rates.day) await this.keepRates(rates);
      lastRates.set(read, rates);
    } catch {
      rates = lastRates.get(read);
    }
    let rate = rates === undefined ? null : perUsdOf(currency, rates);
    if (rate === null) {
      const kept = await this.keptRates(currency);
      if (kept !== undefined) {
        rates = kept;
        rate = perUsdOf(currency, kept);
        if (!lastRates.has(read)) lastRates.set(read, kept);
      }
    }
    if (rate !== null && rates !== undefined) await this.alertStale(rates.day);
    this.fxRates.set(currency, rate);
    return rate;
  }

  private async keepRates(rates: DayRates): Promise<void> {
    try {
      await withTx(this.pool, (tx) =>
        tx.q(`insert into wallet.exchange_rate (day, per_euro, read_at) values ($1, $2, $3) on conflict (day) do nothing`, [
          rates.day,
          JSON.stringify(Object.fromEntries(rates.perEuro)),
          this.now(),
        ]),
      );
    } catch {
    }
  }

  private async keptRates(currency: string): Promise<DayRates | undefined> {
    const c = currency.toUpperCase();
    const r = await this.pool.query<{ day: string; per_euro: Record<string, string> }>(
      `select to_char(day, 'YYYY-MM-DD') as day, per_euro from wallet.exchange_rate
        where per_euro ? 'USD' and ($1 = 'EUR' or per_euro ? $1) order by day desc limit 1`,
      [c],
    );
    const x = r.rows[0];
    return x === undefined ? undefined : { day: x.day, perEuro: new Map(Object.entries(x.per_euro)) };
  }

  private async alertStale(day: string): Promise<void> {
    const now = this.now();
    if (now.getTime() - Date.parse(`${day}T00:00:00Z`) <= RATES_FRESH_MS) return;
    const today = now.toISOString().slice(0, 10);
    if (staleAlertedOn === today) return;
    try {
      await withTx(this.pool, async (tx) => {
        await tx.q(`select pg_advisory_xact_lock(hashtext('wallet.rebill_rate_stale'))`);
        await tx.q(
          `insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at)
           select $1, 'rebill_rate_stale', null, null, $2, $3
            where not exists (select 1 from wallet.internal_alert a where a.kind = 'rebill_rate_stale' and a.detail ->> 'on' = $4::text)`,
          [uuidv7(), JSON.stringify({ on: today, day }), now, today],
        );
      });
      staleAlertedOn = today;
    } catch {
    }
  }

  private currencyOf(info: SubInfo): string | null {
    return info.ledger === null ? null : info.ledger.slice(info.accountId.length + 1);
  }

  private async loadRate(info: SubInfo): Promise<void> {
    const currency = this.currencyOf(info);
    if (info.subRow !== null && currency !== null && currency !== USD) await this.perUsd(currency);
  }

  private rated(info: SubInfo, term: RebillTerm | null): RebillTerm | null {
    if (term === null || term === 'account-price' || this.cfg.exchange === undefined) return term;
    const currency = this.currencyOf(info);
    if (currency === null || currency === USD) return term;
    return { ...term, perUsd: this.fxRates.get(currency) ?? null };
  }

  private termFor(info: SubInfo, terms: RebillTerms, item: string): RebillTerm | null {
    if (!info.subRow) return null;
    const kind = kindOf(item);
    const set = kind === null ? undefined : terms.get(kind);
    return set?.rebill === true && set.markupBps !== null ? this.rated(info, { markupBps: set.markupBps }) : null;
  }

  async rebilledPrices(subAccountId: string, accountId?: string): Promise<{ item: string; price: Millionths }[]> {
    const info = await this.sub(subAccountId, accountId);
    await this.loadRate(info);
    const margins = await this.marginsFor(info.accountId);
    const now = this.now();
    const version = this.prices.versionAt(now);
    const terms = await this.rebillTerms(info);
    return this.prices.items(version).map((item) => {
      const term = this.termFor(info, terms, item);
      const per = this.prices.line(item, version).per;
      return { item, price: term === null ? 0n : (this.prices.theirPrice(info.accountId, term, item, per, version, now, margins) ?? 0n) };
    });
  }

  async clientPrices(subAccountId: string, asks: readonly { item: string; units: number; unitsOut?: number }[]): Promise<({ amount: Millionths; currency: string } | null)[]> {
    const info = await this.sub(subAccountId);
    const terms = await this.termsOf(info.accountId, subAccountId);
    await this.loadRate(info);
    const margins = await this.marginsFor(info.accountId);
    const now = this.now();
    const version = this.prices.versionAt(now);
    const currency = this.currencyOf(info);
    const priced = (term: RebillTerm, a: (typeof asks)[number]): Millionths | null => {
      let sum = 0n;
      for (const b of billedItems(a.item, BigInt(a.units), BigInt(a.unitsOut ?? 0))) {
        const p = this.prices.theirPrice(info.accountId, term, b.item, b.units, version, now, margins);
        if (p === null) return null;
        sum += p;
      }
      return sum;
    };
    return asks.map((a) => {
      const term = this.termFor(info, terms, a.item);
      let amount: Millionths | null = null;
      try {
        amount = term === null ? null : priced(term, a);
      } catch {
      }
      return amount === null || currency === null ? null : { amount, currency };
    });
  }

  async markupPrices(accountId: string, asks: readonly { item: string; markupBps: number; currency: string }[]): Promise<(Millionths | null)[]> {
    const margins = await this.marginsFor(accountId);
    const now = this.now();
    const out: (Millionths | null)[] = [];
    for (const a of asks) {
      try {
        const perUsd = await this.perUsd(a.currency);
        out.push(this.prices.theirPrice(accountId, { markupBps: a.markupBps, perUsd }, a.item, 1n, this.prices.versionAt(now), now, margins));
      } catch {
        out.push(null);
      }
    }
    return out;
  }

  async ourPrices(accountId: string, asks: readonly { item: string; units: bigint }[]): Promise<(Millionths | null)[]> {
    const margins = await this.marginsFor(accountId);
    const now = this.now();
    let version: number;
    try {
      version = this.prices.versionAt(now);
    } catch {
      return asks.map(() => null);
    }
    return asks.map((a) => {
      try {
        return this.prices.estimate({ accountId, item: a.item, units: a.units, version, at: now, rebill: null, margins }, this.cfg.ai).slice;
      } catch {
        return null;
      }
    });
  }

  private async marginsFor(accountId: string): Promise<PlanMargins | null> {
    return this.cfg.margins === undefined ? null : await this.cfg.margins(accountId, this.pool);
  }

  async ensureRebilledWallet(accountId: string, subAccountId: string, o: { missing?: boolean } = {}): Promise<void> {
    if (!o.missing) {
      const open = await this.pool.query(`select 1 from wallet.balance_row where account_id = $1 and sub_account_id = $2 and kind = 'sub_wallet'`, [accountId, subAccountId]);
      if (open.rows.length > 0) return;
    }
    const rebilled = [...(await this.termsOf(accountId, subAccountId)).values()].find((t) => t.rebill);
    if (!rebilled) return;
    const chosen = await this.pool.query<{ ledger: string }>(`select ledger from wallet.ledger_account where code = $1`, [code.agencyPayments(accountId)]);
    const ledger = chosen.rows[0]?.ledger;
    const currency = await this.pool.query<{ c: string }>('select public.rebilling_currency_choose($1, $2) as c', [accountId, ledger ? ledger.slice(accountId.length + 1) : rebilled.currency]);
    await this.openSubAccount({ accountId, subAccountId, rebillCurrency: currency.rows[0]?.c ?? rebilled.currency });
  }

  async extend(o: { subAccountId: string; reservationId: string; n: number; units: bigint }): Promise<ExtendResult> {
    const info = await this.prepared(o.subAccountId, await this.reservationAccount(o.subAccountId, o.reservationId));
    for (let attempt = 0; ; attempt++) {
      const r = await this.sliceOp(info, { kind: 'extend', reservationId: o.reservationId, n: o.n, units: o.units });
      if (!isShort(r)) return r === 'extended' ? 'extended' : r === 'closed' ? 'closed' : 'refused';
      if (r.short === 'sub' || attempt >= 10) return 'refused';
      const moved = await this.refill(info.accountId, o.subAccountId, r.required);
      if (moved.moved === 0n && !moved.covered) return 'refused';
      if (r.owed !== undefined) await this.applyDeferred(o.subAccountId, info.accountId);
    }
  }

  async settle(u: UsageReport): Promise<SettleResult> {
    const named = u.reservationId ? await this.reservationAccount(u.subAccountId, u.reservationId) : undefined;
    const info = await this.prepared(u.subAccountId, named ?? u.accountId);
    const r = await this.sliceOp(info, { kind: 'settle', u });
    if (r === 'settled' || r === 'released' || r === 'charged_late' || r === 'deferred' || r === 'replay') return r;
    throw new Error(`unexpected settlement result ${JSON.stringify(r, (_k, v: unknown) => (typeof v === 'bigint' ? s(v) : v))}`);
  }

  async charge(u: UsageReport): Promise<ChargeResult> {
    const direction = u.direction ?? 'inbound';
    if (direction !== 'inbound') {
      throw new WalletRefusal('reservation_required', `Only usage we did not start is charged without a reservation, not ${direction} usage`, { op: u.opId });
    }
    const info = await this.prepared(u.subAccountId, u.accountId);
    const r = await this.sliceOp(info, { kind: 'charge', u: { ...u, direction: u.direction ?? 'inbound' } });
    if (r === 'charged' || r === 'deferred' || r === 'replay') return r;
    throw new Error('unexpected charge result');
  }

  private async reservationAccount(subAccountId: string, reservationId: string): Promise<string | undefined> {
    const r = await this.pool.query<{ account_id: string }>(`select account_id from wallet.reservation where id = $1 and sub_account_id = $2`, [reservationId, subAccountId]);
    return r.rows[0]?.account_id;
  }

  async markAttempted(subAccountId: string, opId: string): Promise<boolean> {
    const r = await this.pool.query(
      `update wallet.permit set status = 'attempted' where sub_account_id = $1 and op_id = $2 and status = 'queued' returning id`,
      [subAccountId, opId],
    );
    return (r.rowCount ?? 0) > 0;
  }

  async reservationOpen(subAccountId: string, reservationId: string): Promise<{ opId: string; open: boolean; item: string; units: number } | null> {
    const r = await this.pool.query<{ op_id: string; open: boolean; item: string; units: string }>(
      `select op_id, (state = any($3::text[]) and members_open > 0) as open, item, units::text from wallet.reservation where id = $1 and sub_account_id = $2`,
      [reservationId, subAccountId, [...OPEN]],
    );
    const row = r.rows[0];
    return row ? { opId: row.op_id, open: row.open, item: row.item, units: Number(row.units) } : null;
  }

  async saveProviderRef(subAccountId: string, opId: string, ref: string): Promise<void> {
    await this.pool.query(`update wallet.permit set provider_ref = $3 where sub_account_id = $1 and op_id = $2 and provider_ref is null`, [subAccountId, opId, ref]);
  }

  async recordWithoutLines(u: UsageReport, outcome: 'own_key' | 'rejected' | 'emergency'): Promise<boolean> {
    const info = await this.sub(u.subAccountId, u.accountId);
    const when = u.happenedAt ?? this.now();
    const r = await this.pool.query(
      `insert into wallet.usage_event (id, account_id, sub_account_id, op_id, provider, provider_ref, direction, item, price_version, quantity, outcome,
         service_location, jurisdiction, happened_at, created_at)
       values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) on conflict do nothing`,
      [
        uuidv7(), info.accountId, u.subAccountId, u.opId, u.provider, u.providerRef, u.direction ?? 'inbound', u.item, this.prices.versionAt(when),
        s(u.quantity), outcome, u.serviceLocation ?? null, u.jurisdiction ?? null, when, this.now(),
      ],
    );
    return (r.rowCount ?? 0) > 0;
  }

  async reserveBatch(o: { subAccountId: string; opId: string; item: string; units: bigint }): Promise<ReserveResult> {
    const info = await this.prepared(o.subAccountId);
    let refills = 0;
    let minUnits = o.units;
    let refillFoundNothing = false;
    let paused = false;
    if (!this.holdable(o.item)) return { status: 'refused', reason: 'unpriced', refills };
    await this.loadRate(info);
    const margins = await this.marginsFor(info.accountId);
    const term = this.termFor(info, await this.rebillTerms(info), o.item);
    if (term !== null && term !== 'account-price' && term.perUsd === null) return { status: 'refused', reason: 'unpriced', refills };
    if (!(await this.paysOwed(info))) return { status: 'refused', reason: 'wallet_empty', refills };
    for (let attempt = 0; attempt < 8; attempt++) {
      const r = await withTx(this.pool, (tx) => this.reserveBatchTx(tx, info, o, minUnits, margins));
      if ('status' in r) return { ...r, refills };
      if (r.short === 'sub') {
        if (minUnits > 1n) {
          minUnits = 1n;
          continue;
        }
        return { status: 'refused', reason: 'client_wallet_empty', refills };
      }
      if (!refillFoundNothing) {
        const one = r.required / minUnits;
        const moved = await this.refill(info.accountId, o.subAccountId, r.required, one);
        if (moved.moved > 0n) refills++;
        if (moved.moved > 0n && moved.moved < r.required - (r.have ?? 0n)) minUnits = 1n;
        if (moved.moved > 0n || moved.covered) continue;
        refillFoundNothing = true;
        paused = moved.paused;
      }
      if (minUnits > 1n) {
        minUnits = 1n;
        continue;
      }
      return { status: 'refused', reason: paused ? 'account_paused' : 'wallet_empty', refills };
    }
    return { status: 'refused', reason: paused ? 'account_paused' : 'wallet_empty', refills };
  }

  private async paysOwed(info: SubInfo): Promise<boolean> {
    const owed = async () =>
      BigInt((await this.pool.query<{ t: string }>(`select coalesce(sum(slice_amount), 0)::text as t from wallet.deferred_charge where account_id = $1 and sub_account_id = $2 and applied_at is null`, [info.accountId, info.subAccountId])).rows[0]?.t ?? '0');
    const before = await owed();
    if (before === 0n) return true;
    await this.refill(info.accountId, info.subAccountId, before);
    await this.applyDeferred(info.subAccountId, info.accountId);
    return (await owed()) === 0n;
  }

  private async reserveBatchTx(
    tx: Tx,
    info: SubInfo,
    o: { subAccountId: string; opId: string; item: string; units: bigint },
    minUnits: bigint,
    margins: PlanMargins | null,
  ): Promise<Extract<ReserveResult, { status: 'reserved' | 'replay' }> | Short> {
    const a = info.accountId;
    const sub = info.subAccountId;
    const now = this.now();
    const version = this.prices.versionAt(now);
    const term = this.termFor(info, await this.rebillTerms(info, tx), o.item);
    const unit = this.prices.estimate({ accountId: a, item: o.item, units: 1n, version, at: now, rebill: term, margins }, this.cfg.ai);
    const subRow = term === null ? null : info.subRow;
    await this.lockSub(tx, info);
    const prior = await tx.q<{ id: string; units: string; slice_amount: string; sub_amount: string; unit_slice: string; unit_sub: string }>(
      `select id, units::text, slice_amount::text, sub_amount::text, unit_slice::text, unit_sub::text
         from wallet.reservation where sub_account_id = $1 and op_id = $2`,
      [sub, o.opId],
    );
    const p0 = prior[0];
    if (p0) {
      const units = BigInt(p0.units);
      return { status: 'replay', reservationId: p0.id, units, amount: units * BigInt(p0.unit_slice), subAmount: units * BigInt(p0.unit_sub), refills: 0 };
    }
    const r = await tx.one<{ units: string; slice_available: string; sub_available: string | null }>(
      `select units::text, slice_available::text, sub_available::text from wallet.reserve_batch($1, $2, $3, $4, $5, $6, $7)`,
      [info.sliceRow, subRow, s(o.units), s(minUnits), s(unit.slice), s(unit.sub), now],
    );
    const k = BigInt(r.units);
    if (k === 0n) {
      const sliceAvail = BigInt(r.slice_available);
      const subAvail = r.sub_available === null ? null : BigInt(r.sub_available);
      const want = minUnits;
      const subCovers = (n: bigint) => term === null || subAvail === null || unit.sub === 0n || max(0n, subAvail) / unit.sub >= n;
      const sliceCovers = unit.slice === 0n || max(0n, sliceAvail) / unit.slice >= want;
      if (!subCovers(1n) || (sliceCovers && !subCovers(want))) return { short: 'sub', required: 0n };
      return { short: 'slice', required: want * unit.slice, have: max(0n, sliceAvail) };
    }
    this.faults.afterBatchSliceUpdate?.(o.opId);
    const id = uuidv7(now.getTime());
    const ins = await tx.q(
      `insert into wallet.reservation (id, account_id, sub_account_id, op_id, rebill, rebill_bps, rebill_per_usd_n, rebill_per_usd_d, item, price_version, priced_at, units, slice_amount, sub_amount,
         unit_slice, unit_sub, is_batch, members_open, uses_floor, state, deadline, hold_until, created_at)
       values ($1, $2, $3, $4, $5, $17, $18, $19, $6, $7, $8, $9, $10, $11, $12, $13, true, $14, false, 'held', $15, $16, $8)
       on conflict (sub_account_id, op_id) do nothing returning id`,
      [
        id, a, sub, o.opId, term !== null, o.item, version, now, s(k), s(k * unit.slice), s(k * unit.sub), s(unit.slice), s(unit.sub), Number(k),
        new Date(now.getTime() + this.cfg.deadlineMs), new Date(now.getTime() + this.cfg.longestHoldMs),
        term !== null && term !== 'account-price' ? term.markupBps : null,
        rateOf(term)?.n.toString() ?? null,
        rateOf(term)?.d.toString() ?? null,
      ],
    );
    if (ins.length === 0) throw new RetryableAbort('a concurrent copy of a batch reservation won; retrying');
    const members = Array.from({ length: Number(k) }, (_, m) => Wallet.memberOpId(o.opId, m + 1));
    await tx.q(
      `insert into wallet.permit (id, reservation_id, account_id, sub_account_id, op_id, status, created_at)
       select pid, $1, $2, $3, op, 'queued', $4 from unnest($5::uuid[], $6::text[]) as t(pid, op)`,
      [id, a, sub, now, members.map(() => uuidv7(now.getTime())), members],
    );
    const nowIso = now.toISOString();
    if (unit.slice > 0n) await post(tx, this.accounts, { opKey: `${o.opId}:reserve`, ledger: USD, kind: 'reserve', item: o.item, accountId: a, subAccountId: sub, debit: code.slice(a, sub), credit: code.held(a, sub), amount: k * unit.slice }, nowIso);
    if (term !== null && unit.sub > 0n && info.ledger) {
      await post(tx, this.accounts, { opKey: `${o.opId}:reserve:agency`, ledger: info.ledger, kind: 'reserve', item: o.item, accountId: a, subAccountId: sub, debit: code.cw(a, sub), credit: code.cwHeld(a, sub), amount: k * unit.sub }, nowIso);
    }
    await tx.q(
      `update wallet.balance_row
          set spend_rate = (spend_rate * exp(-greatest(0, extract(epoch from ($2::timestamptz - coalesce(last_spend_at, $2::timestamptz)))) / 60.0))::bigint + $3,
              last_spend_at = greatest(coalesce(last_spend_at, $2::timestamptz), $2::timestamptz)
        where id = $1`,
      [info.sliceRow, now, s(k * unit.slice)],
    );
    return { status: 'reserved', reservationId: id, units: k, amount: k * unit.slice, subAmount: k * unit.sub, refills: 0 };
  }

  async expireDue(limit = 1000): Promise<number> {
    const now = this.now();
    const r = await this.pool.query<{ id: string; account_id: string; sub_account_id: string }>(
      `select id, account_id, sub_account_id from wallet.reservation
        where (state = 'held' and deadline < $1) or (state in ('held', 'unknown') and hold_until < $1)
        order by id limit $2`,
      [now, limit],
    );
    let n = 0;
    for (const x of r.rows) {
      try {
        if (await this.expireOne(x.account_id, x.sub_account_id, x.id)) n++;
      } catch (error) {
        await this.alert(null, 'expiry_failed', x.account_id, x.sub_account_id, { reservation: x.id, why: error instanceof Error ? error.message : String(error) }).catch(() => undefined);
      }
    }
    return n;
  }

  private async expireOne(accountId: string, subAccountId: string, reservationId: string): Promise<boolean> {
    const info = await this.prepared(subAccountId, accountId);
    return withTx(this.pool, async (tx) => {
      const now = this.now();
      tx.touch('operation', reservationId);
      const rows = await tx.q<OpenReservation & { deadline: Date; hold_until: Date }>(
        `select id, op_id, state, item, price_version, priced_at, slice_amount::text, sub_amount::text, unit_slice::text, unit_sub::text,
                is_batch, members_open, uses_floor, extensions, rebill, rebill_bps, deadline, hold_until
           from wallet.reservation where id = $1 for update skip locked`,
        [reservationId],
      );
      const r = rows[0];
      if (!r || !OPEN.has(r.state)) return false;
      const pastDeadline = r.deadline < now;
      const pastHold = r.hold_until < now;
      if (!pastDeadline && !pastHold) return false;
      let releaseSlice = 0n;
      let releaseSub = 0n;
      let membersClosed = 0;
      let state: string;
      if (pastDeadline) {
        const cancelled = await tx.q<{ id: string }>(
          `update wallet.permit set status = 'cancelled' where reservation_id = $1 and status = 'queued' returning id`,
          [r.id],
        );
        membersClosed += cancelled.length;
        if (r.is_batch) {
          releaseSlice += BigInt(cancelled.length) * BigInt(r.unit_slice);
          releaseSub += BigInt(cancelled.length) * BigInt(r.unit_sub);
        } else if (cancelled.length > 0) {
          releaseSlice += BigInt(r.slice_amount);
          releaseSub += BigInt(r.sub_amount);
        }
      }
      const open = r.members_open - membersClosed;
      if (pastHold && open > 0) {
        const unmatched = await tx.q<{ id: string }>(
          `update wallet.permit set status = 'released' where reservation_id = $1 and status = 'attempted' returning id`,
          [r.id],
        );
        membersClosed += unmatched.length;
        releaseSlice = BigInt(r.slice_amount);
        releaseSub = BigInt(r.sub_amount);
        state = 'released_unmatched';
      } else if (open === 0) {
        state = 'expired';
      } else {
        state = 'unknown';
      }
      await this.lockSub(tx, info);
      const a = info.accountId;
      const sub = info.subAccountId;
      const lines: LineSpec[] = [];
      const op = `expire:${r.id}:${now.toISOString()}`;
      if (releaseSlice > 0n) lines.push({ ledger: USD, kind: 'expire', item: r.item, debit: code.held(a, sub), credit: code.slice(a, sub), amount: releaseSlice, opId: op });
      if (releaseSub > 0n && info.ledger) lines.push({ ledger: info.ledger, kind: 'expire', item: r.item, debit: code.cwHeld(a, sub), credit: code.cw(a, sub), amount: releaseSub, opId: op });
      const res = await this.applyGroups(tx, [{ lines, cause: 'expire', limit: () => null }]);
      if (!res[0]?.ok) throw new Error('wallet: the database refused an expiry');
      await this.writeLines(tx, a, sub, lines);
      await tx.q(
        `update wallet.reservation set state = $2, slice_amount = slice_amount - $3, sub_amount = sub_amount - $4, members_open = members_open - $5,
                closed_at = case when $2 in ('expired', 'released_unmatched') then $6::timestamptz else closed_at end
          where id = $1`,
        [r.id, state, s(releaseSlice), s(releaseSub), membersClosed, now],
      );
      return state !== r.state || releaseSlice > 0n || releaseSub > 0n;
    });
  }

  private async chunkFor(info: SubInfo): Promise<bigint> {
    const r = await this.pool.query<{ refill_chunk: string | null; spend_rate: string; last_spend_at: Date | null }>(
      `select refill_chunk::text, spend_rate::text, last_spend_at from wallet.balance_row where id = $1`,
      [info.sliceRow],
    );
    const x = r.rows[0];
    if (x?.refill_chunk) return BigInt(x.refill_chunk);
    const p = this.cfg.refill;
    if (p.kind === 'fixed') return p.chunk;
    let rate = 0n;
    if (x?.last_spend_at) {
      const dt = Math.max(0, (this.now().getTime() - x.last_spend_at.getTime()) / 1000);
      rate = BigInt(Math.floor(Number(x.spend_rate) * Math.exp(-dt / 60)));
    }
    const want = (rate * BigInt(Math.round(p.seconds * 1000))) / 60_000n;
    return want < p.min ? p.min : want > p.max ? p.max : want;
  }

  async refill(accountId: string, subAccountId: string, required: Millionths | null, atLeast?: Millionths | 'any'): Promise<RefillResult> {
    const prev = this.refilling.get(subAccountId) ?? Promise.resolve();
    const p = prev.then(() => this.refillOnce(accountId, subAccountId, required, atLeast));
    const tail = p.then(
      () => undefined,
      () => undefined,
    );
    this.refilling.set(subAccountId, tail);
    void tail.then(() => {
      if (this.refilling.get(subAccountId) === tail) this.refilling.delete(subAccountId);
    });
    return p;
  }

  private readonly refilling = new Map<string, Promise<void>>();

  private async refillOnce(accountId: string, subAccountId: string, required: Millionths | null, atLeast?: Millionths | 'any'): Promise<RefillResult> {
    const info = await this.prepared(subAccountId);
    const acct = await this.account(accountId);
    const peek = await this.pool.query<{ available: string }>(`select available::text from wallet.balance_row where id = $1`, [info.sliceRow]);
    const seen = BigInt(peek.rows[0]?.available ?? '0');
    if (required !== null && seen >= required) return { moved: 0n, returned: 0n, covered: true, paused: false };
    let chunk = await this.chunkFor(info);
    if (required !== null && chunk < required - seen) chunk = required - seen;
    const shareBps = this.cfg.refill.kind === 'recentSpend' && !(await this.hasOwnChunk(info)) ? this.cfg.refill.maxShareOfAccountBps : 10_000;
    return withTx(this.pool, async (tx) => {
      const now = this.now();
      const ar = await this.lockAccount(tx, acct);
      if (ar.paused) return { moved: 0n, returned: 0n, covered: false, paused: true };
      const posts: { p: Posting; limit?: bigint | null; cause?: string }[] = [];
      let returned = 0n;
      const target = info.subAccountId;
      if (ar.available < chunk) {
        const idleBefore = new Date(now.getTime() - this.cfg.idleMs);
        const candidates = await tx.q<{ sub_account_id: string }>(
          `select sub_account_id from wallet.balance_row b
            where account_id = $1 and kind = 'slice' and sub_account_id <> $2 and available > 0 and (last_spend_at is null or last_spend_at < $3) and ${NOT_OWING}
            order by sub_account_id`,
          [accountId, target, idleBefore],
        );
        const ids = candidates.map((c) => c.sub_account_id);
        returned += await this.takeBack(tx, acct, ids.filter((x) => x < target), idleBefore, posts);
        await this.lockSub(tx, info, true);
        returned += await this.takeBack(tx, acct, ids.filter((x) => x > target), idleBefore, posts);
      } else {
        await this.lockSub(tx, info, true);
      }
      if (posts.length) await this.postNow(tx, posts);
      const sl = await tx.one<{ available: string }>(`select available::text from wallet.balance_row where id = $1`, [info.sliceRow]);
      const short = required === null ? 1n : required - BigInt(sl.available);
      if (short <= 0n) return { moved: 0n, returned, covered: true, paused: false };
      const least = atLeast === undefined || required === null ? short : atLeast === 'any' ? 1n : max(1n, min(short, atLeast - BigInt(sl.available)));
      const mv = await tx.q<{ mv: string }>(
        `with a as (
           select least($2::bigint, available, greatest($3::bigint, available * $4 / 10000)) as mv
             from wallet.balance_row where id = $1)
         select mv::text from a where mv >= $5 and mv > 0`,
        [acct.row, s(max(chunk, short)), s(short), shareBps, s(least)],
      );
      const amount = mv[0] ? BigInt(mv[0].mv) : 0n;
      if (amount > 0n) {
        await this.postNow(tx, [
          {
            p: { opKey: `refill:${target}:${uuidv7(now.getTime())}`, ledger: USD, kind: 'refill', accountId, subAccountId: target, debit: code.wallet(accountId), credit: code.slice(accountId, target), amount },
            limit: 0n,
          },
        ]);
      }
      return { moved: amount, returned, covered: false, paused: false };
    });
  }

  private async hasOwnChunk(info: SubInfo): Promise<boolean> {
    const r = await this.pool.query<{ c: boolean }>(`select refill_chunk is not null as c from wallet.balance_row where id = $1`, [info.sliceRow]);
    return r.rows[0]?.c ?? false;
  }

  private async takeBack(tx: Tx, acct: AccountInfo, subIds: string[], idleBefore: Date, posts: { p: Posting; limit?: bigint | null }[], owing = false): Promise<bigint> {
    if (subIds.length === 0) return 0n;
    for (const id of subIds) tx.touch('slice', id);
    const got = await tx.q<{ sub_account_id: string; available: string }>(
      `select sub_account_id, available::text from wallet.balance_row b
        where kind = 'slice' and account_id = $1 and sub_account_id = any($2::uuid[]) and available > 0 and (last_spend_at is null or last_spend_at < $3)
          ${owing ? '' : `and ${NOT_OWING}`}
        order by sub_account_id for update of b skip locked`,
      [acct.accountId, subIds, idleBefore],
    );
    let total = 0n;
    for (const g of got) {
      const amount = BigInt(g.available);
      await this.sub(g.sub_account_id, acct.accountId, tx);
      posts.push({
        p: { opKey: `return:${g.sub_account_id}:${uuidv7()}`, ledger: USD, kind: 'return', accountId: acct.accountId, subAccountId: g.sub_account_id, debit: code.slice(acct.accountId, g.sub_account_id), credit: code.wallet(acct.accountId), amount },
        limit: 0n,
      });
      total += amount;
    }
    return total;
  }

  async returnIdle(accountId: string): Promise<Millionths> {
    const acct = await this.account(accountId);
    return withTx(this.pool, async (tx) => {
      const idleBefore = new Date(this.now().getTime() - this.cfg.idleMs);
      await this.lockAccount(tx, acct);
      const c = await tx.q<{ sub_account_id: string }>(
        `select sub_account_id from wallet.balance_row b where account_id = $1 and kind = 'slice' and available > 0
            and (last_spend_at is null or last_spend_at < $2) and ${NOT_OWING} order by sub_account_id`,
        [accountId, idleBefore],
      );
      const posts: { p: Posting; limit?: bigint | null }[] = [];
      const total = await this.takeBack(tx, acct, c.map((x) => x.sub_account_id), idleBefore, posts);
      if (posts.length) await this.postNow(tx, posts);
      return total;
    });
  }

  async applyDeferred(subAccountId: string, accountId?: string): Promise<number> {
    const info = await this.prepared(subAccountId, accountId);
    return withTx(this.pool, async (tx) => {
      await this.lockSub(tx, info);
      const rows = await tx.q<{ usage_event_id: string; lines: { ledger: string; kind: string; item: string | null; debit: string; credit: string; amount: string; opId: string }[] }>(
        `select usage_event_id, lines from wallet.deferred_charge where account_id = $1 and sub_account_id = $2 and applied_at is null order by created_at, usage_event_id`,
        [info.accountId, subAccountId],
      );
      let n = 0;
      for (const d of rows) {
        const lines: LineSpec[] = d.lines.map((l) => ({ ...l, amount: BigInt(l.amount) }));
        const res = await this.applyGroups(tx, [{ lines, cause: 'charge', limit: (k, rowId) => (k === 'slice' ? this.inboundLimitOf(rowId) : null) }]);
        if (!res[0]?.ok) break;
        await this.writeLines(tx, info.accountId, subAccountId, lines);
        await tx.q(`update wallet.deferred_charge set applied_at = $2 where usage_event_id = $1`, [d.usage_event_id, this.now()]);
        n++;
      }
      return n;
    });
  }

  private async markArrears(tx: Tx, accountId: string, subAccountId: string, at: Date, kinds: readonly ('slice' | 'sub_wallet')[]): Promise<void> {
    await tx.q(
      `insert into wallet.arrears (row_id, account_id, sub_account_id, since)
       select b.id, b.account_id, b.sub_account_id, $3 from wallet.balance_row b
        where b.account_id = $1 and b.sub_account_id = $2 and b.kind = any($4::text[]) and not ${CLEAR}
       on conflict (row_id) do nothing`,
      [accountId, subAccountId, at, kinds],
    );
  }

  async clearArrears(tx: Tx | null, place?: { accountId: string; subAccountId: string }): Promise<void> {
    const sql = `delete from wallet.arrears a using wallet.balance_row b
                  where b.id = a.row_id and ($1::uuid is null or (b.account_id = $1 and b.sub_account_id = $2)) and ${CLEAR}`;
    const args = [place?.accountId ?? null, place?.subAccountId ?? null];
    if (tx) await tx.q(sql, args);
    else await this.pool.query(sql, args);
  }

  async arrearsOf(accountId: string, subAccountId: string): Promise<{ wallet: 'account' | 'sub-account'; since: Date; owed: Millionths; currency: string }[]> {
    const r = await this.pool.query<{ kind: string; since: Date; ledger: string; owed: string }>(
      `select b.kind, a.since, b.ledger,
              (case when b.kind = 'slice'
                 then greatest(0, greatest(0, coalesce((select sum(d.slice_amount) from wallet.deferred_charge d
                        where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null), 0) - b.available)
                      - coalesce((select case when r.paused then least(r.available, 0) else r.available + ${reclaimable('b', '$3')} end
                                    from wallet.balance_row r where r.account_id = b.account_id and r.kind = 'account'), 0))
                 else greatest(0, -b.available) end)::text as owed
         from wallet.arrears a join wallet.balance_row b on b.id = a.row_id
        where b.account_id = $1 and b.sub_account_id = $2 and not ${CLEAR}
        order by a.since, b.kind`,
      [accountId, subAccountId, new Date(this.now().getTime() - this.cfg.idleMs)],
    );
    return r.rows.map((x) => ({
      wallet: x.kind === 'sub_wallet' ? 'sub-account' : 'account',
      since: x.since,
      owed: BigInt(x.owed),
      currency: x.kind === 'sub_wallet' ? x.ledger.slice(accountId.length + 1) : USD,
    }));
  }

  async hourClose(subAccountId: string, range?: { from: bigint; to: bigint }, accountId?: string): Promise<number> {
    const info = await this.prepared(subAccountId, accountId);
    return withTx(this.pool, async (tx) => {
      await this.lockSub(tx, info);
      const cur = await tx.one<{ posted_through: string }>(`select posted_through::text from wallet.balance_row where id = $1`, [info.sliceRow]);
      const from = range ? range.from : BigInt(cur.posted_through);
      const g = await tx.q<{ hr: Date; ledger: string; kind: string; item: string | null; debit_account_id: string; credit_account_id: string; amt: string; mx: string }>(
        `select date_trunc('hour', applied_at, 'UTC') as hr, ledger, kind, item, debit_account_id, credit_account_id, sum(amount)::text as amt, max(seq)::text as mx
           from wallet.line where sub_account_id = $1 and account_id = $4 and seq > $2 and ($3::bigint is null or seq <= $3)
          group by 1, 2, 3, 4, 5, 6 order by 1, 2, 3, 4, 5, 6`,
        [subAccountId, s(from), range ? s(range.to) : null, info.accountId],
      );
      let mx = from;
      let n = 0;
      for (const r of g) {
        if (BigInt(r.mx) > mx) mx = BigInt(r.mx);
        const hr = r.hr.toISOString();
        const ins = await tx.q(
          `insert into wallet.transfer (id, op_key, ledger, kind, item, account_id, sub_account_id, debit_account_id, credit_account_id, amount, hour, created_at)
           values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) on conflict (op_key) do nothing returning id`,
          [
            uuidv7(), `close:${subAccountId}:${from}:${hr}:${r.ledger}:${r.kind}:${r.item ?? ''}:${r.debit_account_id}:${r.credit_account_id}`,
            r.ledger, r.kind, r.item, info.accountId, subAccountId, r.debit_account_id, r.credit_account_id, r.amt, hr, this.now(),
          ],
        );
        n += ins.length;
        this.faults.hourCloseAfterPosting?.();
      }
      if (!range && mx > from) await tx.q(`update wallet.balance_row set posted_through = $2 where id = $1`, [info.sliceRow, s(mx)]);
      const to = range ? range.to : mx;
      if (to > from) {
        await tx.q(
          `insert into wallet.hour_close (sub_account_id, account_id, from_seq, to_seq, closed_at) values ($1, $2, $3, $4, $5) on conflict do nothing`,
          [subAccountId, info.accountId, s(from), s(to), this.now()],
        );
      }
      return n;
    });
  }

  async repairHourCloses(accountId?: string): Promise<{ subAccountId: string; from: bigint; to: bigint; posted: number }[]> {
    const broken = await this.pool.query<{ account_id: string; sub_account_id: string; posted_through: string }>(
      `select b.account_id, b.sub_account_id, b.posted_through::text from wallet.balance_row b
        where b.kind = 'slice' and b.posted_through > 0 and ($1::uuid is null or b.account_id = $1)
          and (coalesce((select max(c.to_seq) from wallet.hour_close c where c.sub_account_id = b.sub_account_id and c.account_id = b.account_id), 0) < b.posted_through
            or exists (select 1 from wallet.hour_close c where c.sub_account_id = b.sub_account_id and c.account_id = b.account_id and c.from_seq > 0
                        and not exists (select 1 from wallet.hour_close p where p.sub_account_id = c.sub_account_id and p.account_id = c.account_id and p.to_seq = c.from_seq)))
        order by b.sub_account_id, b.account_id`,
      [accountId ?? null],
    );
    const repaired: { subAccountId: string; from: bigint; to: bigint; posted: number }[] = [];
    for (const b of broken.rows) {
      const ranges = await this.pool.query<{ from_seq: string; to_seq: string }>(
        `select from_seq::text, to_seq::text from wallet.hour_close where sub_account_id = $1 and account_id = $2 order by from_seq`,
        [b.sub_account_id, b.account_id],
      );
      const gaps: { from: bigint; to: bigint }[] = [];
      let cursor = 0n;
      for (const r of ranges.rows) {
        if (BigInt(r.from_seq) > cursor) gaps.push({ from: cursor, to: BigInt(r.from_seq) });
        if (BigInt(r.to_seq) > cursor) cursor = BigInt(r.to_seq);
      }
      if (BigInt(b.posted_through) > cursor) gaps.push({ from: cursor, to: BigInt(b.posted_through) });
      for (const gap of gaps) {
        const posted = await this.closeOrAlert(b.account_id, b.sub_account_id, gap);
        if (posted === null) break;
        repaired.push({ subAccountId: b.sub_account_id, ...gap, posted });
        if (posted > 0) {
          await this.alert(null, 'reconciliation_hour_close_repaired', b.account_id, b.sub_account_id, { from: s(gap.from), to: s(gap.to), postings: String(posted) });
        }
      }
    }
    return repaired;
  }

  private async closeOrAlert(accountId: string, subAccountId: string, range?: { from: bigint; to: bigint }): Promise<number | null> {
    try {
      return await this.hourClose(subAccountId, range, accountId);
    } catch (error) {
      await this.alert(null, 'hour_close_failed', accountId, subAccountId, { why: error instanceof Error ? error.message : String(error), ...(range ? { from: s(range.from), to: s(range.to) } : {}) });
      return null;
    }
  }

  async hourCloseAll(accountId?: string): Promise<number> {
    const r = await this.pool.query<{ account_id: string; sub_account_id: string }>(
      `select b.account_id, b.sub_account_id from wallet.balance_row b
        where b.kind = 'slice' and ($1::uuid is null or b.account_id = $1)
          and exists (select 1 from wallet.line l where l.sub_account_id = b.sub_account_id and l.account_id = b.account_id and l.seq > b.posted_through)
        order by b.sub_account_id, b.account_id`,
      [accountId ?? null],
    );
    let n = 0;
    for (const x of r.rows) n += (await this.closeOrAlert(x.account_id, x.sub_account_id)) ?? 0;
    const accts = await this.pool.query<{ account_id: string }>(
      `select account_id from wallet.balance_row where kind = 'account' and ($1::uuid is null or account_id = $1) order by account_id`,
      [accountId ?? null],
    );
    for (const x of accts.rows) {
      try {
        await this.promoUse(x.account_id);
      } catch (error) {
        await this.alert(null, 'promo_use_failed', x.account_id, null, { why: error instanceof Error ? error.message : String(error) });
      }
    }
    return n;
  }

  private async promoNumbers(q: Tx, accountId: string): Promise<{ granted: bigint; posted: bigint; usedLive: bigint; usedPosted: bigint; writtenOff: bigint }> {
    const r = await q.one<{ granted: string; posted: string; written_off: string; net_posted: string; net_unposted: string }>(
      `with g as (select coalesce(sum(amount), 0) as granted, min(created_at) as since from wallet.transfer where ledger = 'PROMO' and kind = 'promo-grant' and account_id = $1),
            u as (select coalesce(sum(amount), 0) as posted from wallet.transfer where ledger = 'PROMO' and kind = 'promo-use' and account_id = $1),
            w as (select coalesce(sum(amount), 0) as written_off from wallet.transfer where ledger = 'PROMO' and kind = 'promo-writeoff' and account_id = $1),
            np as (select coalesce(sum(case when c.type = 'usage' then t.amount when t.kind = 'reversal' or (t.kind = 'credit' and d.type = 'usage') then -t.amount else 0 end), 0) as net
                     from wallet.transfer t join wallet.ledger_account c on c.id = t.credit_account_id join wallet.ledger_account d on d.id = t.debit_account_id cross join g
                    where t.ledger = 'USD' and t.account_id = $1 and g.since is not null and t.created_at >= g.since
                      and (c.type = 'usage' or t.kind = 'reversal' or (t.kind = 'credit' and d.type = 'usage'))),
            nu as (select coalesce(sum(case when c.type = 'usage' then l.amount else -l.amount end), 0) as net
                     from wallet.line l join wallet.ledger_account c on c.id = l.credit_account_id join wallet.ledger_account d on d.id = l.debit_account_id
                     join wallet.balance_row b on b.kind = 'slice' and b.sub_account_id = l.sub_account_id
                    where l.account_id = $1 and l.ledger = 'USD' and (c.type = 'usage' or (l.kind = 'credit' and d.type = 'usage')) and l.seq > b.posted_through)
       select g.granted::text, u.posted::text, w.written_off::text, np.net::text as net_posted, nu.net::text as net_unposted from g, u, w, np, nu`,
      [accountId],
    );
    const granted = BigInt(r.granted);
    const netPosted = BigInt(r.net_posted);
    const net = netPosted + BigInt(r.net_unposted);
    return { granted, posted: BigInt(r.posted), usedLive: min(granted, max(0n, net)), usedPosted: min(granted, max(0n, netPosted)), writtenOff: BigInt(r.written_off) };
  }

  private unspentPromo(p: { granted: bigint; usedLive: bigint; writtenOff: bigint }): Millionths {
    return max(0n, p.granted - p.usedLive - p.writtenOff);
  }

  async promotional(accountId: string): Promise<{ granted: Millionths; unspent: Millionths; writtenOff: boolean }> {
    return withTx(this.pool, async (tx) => {
      const p = await this.promoNumbers(tx, accountId);
      return { granted: p.granted, unspent: this.unspentPromo(p), writtenOff: p.writtenOff > 0n };
    });
  }

  async promoWriteOff(accountId: string, opId: string): Promise<Millionths> {
    await this.promoUse(accountId);
    const granted = await this.pool.query(`select 1 from wallet.transfer where account_id = $1 and ledger = $2 and kind = 'promo-grant' limit 1`, [accountId, PROMO]);
    if (granted.rows.length === 0) return 0n;
    const acct = await this.account(accountId);
    return withTx(this.pool, async (tx) => {
      await this.lockAccount(tx, acct);
      const p = await this.promoNumbers(tx, accountId);
      const left = p.granted - p.posted - p.writtenOff;
      if (left <= 0n) return 0n;
      await this.postNow(tx, [
        { p: { opKey: `promo-writeoff:${opId}:usd`, ledger: USD, kind: 'promo-writeoff', accountId, debit: code.wallet(accountId), credit: code.promoExpense, amount: left } },
        { p: { opKey: `promo-writeoff:${opId}:promo`, ledger: PROMO, kind: 'promo-writeoff', accountId, debit: code.promo(accountId), credit: code.promoIssued, amount: left } },
      ]);
      return left;
    });
  }

  async promoUse(accountId: string): Promise<Millionths> {
    return withTx(this.pool, async (tx) => {
      const p = await this.promoNumbers(tx, accountId);
      if (p.usedPosted <= p.posted) return 0n;
      const amount = p.usedPosted - p.posted;
      await post(tx, this.accounts, { opKey: `promo-use:${accountId}:${p.usedPosted}`, ledger: PROMO, kind: 'promo-use', accountId, debit: code.promo(accountId), credit: code.promoUsed, amount }, this.now().toISOString());
      return amount;
    });
  }

  async topUp(o: { accountId: string; amount: Millionths; opId: string; paymentRef: string; actor: Principal; paymentAccount?: string }): Promise<boolean> {
    const acct = await this.account(o.accountId);
    const fresh = await withTx(this.pool, async (tx) => {
      await this.lockAccount(tx, acct);
      const f = await this.postNow(tx, [
        {
          p: {
            opKey: o.opId, ledger: USD, kind: 'topup', accountId: o.accountId, debit: code.stripeOurs, credit: code.wallet(o.accountId), amount: o.amount,
            paymentAccount: o.paymentAccount ?? 'pa_ours', paymentRef: o.paymentRef, liabilityHolder: 'ours', principalKind: o.actor.kind, principalId: o.actor.id,
          },
        },
      ]);
      await tx.q(`update wallet.balance_row set paused = false where id = $1 and paused and available >= 0`, [acct.row]);
      return f;
    });
    await this.coverShortSlices(o.accountId);
    return fresh;
  }

  async coverShortAll(limit = 500): Promise<number> {
    const r = await this.pool.query<{ account_id: string; sub_account_id: string }>(
      `with owing as (
         select b.account_id, b.sub_account_id from wallet.arrears x join wallet.balance_row b on b.id = x.row_id and b.kind = 'slice'
         union
         select d.account_id, d.sub_account_id from wallet.deferred_charge d where d.applied_at is null),
       need as (
         select o.account_id, o.sub_account_id, b.available, ${reclaimable('b', '$2')} as idle,
                coalesce((select sum(d.slice_amount) from wallet.deferred_charge d
                           where d.account_id = o.account_id and d.sub_account_id = o.sub_account_id and d.applied_at is null), 0) as deferred
           from owing o join wallet.balance_row b on b.account_id = o.account_id and b.sub_account_id = o.sub_account_id and b.kind = 'slice')
       select n.account_id, n.sub_account_id from need n
         join wallet.balance_row a on a.account_id = n.account_id and a.kind = 'account' and not a.paused
        where (n.deferred - n.available > 0 and a.available + n.idle >= n.deferred - n.available) or (n.deferred > 0 and n.deferred <= n.available)
        order by n.account_id, n.sub_account_id limit $1`,
      [limit, new Date(this.now().getTime() - this.cfg.idleMs)],
    );
    for (const x of r.rows) {
      try {
        await this.coverShort(x.account_id, x.sub_account_id, false);
      } catch (error) {
        await this.alert(null, 'cover_short_failed', x.account_id, x.sub_account_id, { why: error instanceof Error ? error.message : String(error) });
      }
    }
    return r.rows.length;
  }

  private async coverShortSlices(accountId: string): Promise<void> {
    const neg = await this.pool.query<{ sub_account_id: string; available: string }>(
      `select b.sub_account_id, b.available::text from wallet.balance_row b
         left join wallet.arrears x on x.row_id = b.id
        where b.account_id = $1 and b.kind = 'slice'
          and (b.available < 0 or exists (select 1 from wallet.deferred_charge d where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null))
        order by x.since nulls last, b.sub_account_id`,
      [accountId],
    );
    for (const r of neg.rows) await this.coverShort(accountId, r.sub_account_id);
  }

  private async coverShort(accountId: string, subAccountId: string, partly = true): Promise<void> {
    const owed = await this.pool.query<{ t: string }>(
      `select coalesce(sum(slice_amount), 0)::text as t from wallet.deferred_charge where account_id = $1 and sub_account_id = $2 and applied_at is null`,
      [accountId, subAccountId],
    );
    await this.refill(accountId, subAccountId, BigInt(owed.rows[0]?.t ?? '0'), partly ? 'any' : undefined);
    await this.applyDeferred(subAccountId, accountId);
    await this.clearArrears(null, { accountId, subAccountId });
  }

  async closeSlice(accountId: string, subAccountId: string): Promise<{ returned: Millionths; left: Millionths }> {
    const slice = async (): Promise<{ available: bigint; reserved: bigint; deferred: boolean } | null> => {
      const r = await this.pool.query<{ available: string; reserved: string; deferred: boolean }>(
        `select b.available::text, b.reserved::text,
                exists (select 1 from wallet.deferred_charge d where d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null) as deferred
           from wallet.balance_row b where b.account_id = $1 and b.kind = 'slice' and b.sub_account_id = $2`,
        [accountId, subAccountId],
      );
      const x = r.rows[0];
      return x ? { available: BigInt(x.available), reserved: BigInt(x.reserved), deferred: x.deferred } : null;
    };
    const before = await slice();
    if (!before || (before.available === 0n && before.reserved === 0n && !before.deferred)) return { returned: 0n, left: 0n };
    if (before.reserved !== 0n) {
      const open = await this.pool.query<{ id: string }>(`select id from wallet.reservation where account_id = $1 and sub_account_id = $2 and state in ('held', 'unknown') order by id`, [accountId, subAccountId]);
      for (const r of open.rows) await this.expireOne(accountId, subAccountId, r.id);
    }
    if (before.available < 0n || before.deferred) await this.coverShort(accountId, subAccountId);
    const acct = await this.account(accountId);
    const returned = await withTx(this.pool, async (tx) => {
      await this.lockAccount(tx, acct);
      const posts: { p: Posting; limit?: bigint | null }[] = [];
      const total = await this.takeBack(tx, acct, [subAccountId], new Date(this.now().getTime() + 1), posts, true);
      if (posts.length) await this.postNow(tx, posts);
      return total;
    });
    const after = await slice();
    return { returned, left: (after?.available ?? 0n) + (after?.reserved ?? 0n) };
  }

  async clientTopUp(o: { subAccountId: string; accountId?: string; amount: Millionths; opId: string; paymentRef: string; actor: Principal }): Promise<boolean> {
    const info = await this.prepared(o.subAccountId, o.accountId);
    if (!info.subRow || !info.ledger) throw new WalletRefusal('no_sub_account_wallet', 'This Sub-account has no Sub-account Wallet: its Account does not rebill it');
    const ledger = info.ledger;
    return withTx(this.pool, async (tx) => {
      tx.touch('sub_wallet', info.subAccountId);
      await tx.q(`select 1 from wallet.balance_row where id = $1 for update`, [info.subRow]);
      return this.postNow(tx, [
        {
          p: {
            opKey: o.opId, ledger, kind: 'client-topup', accountId: info.accountId, subAccountId: info.subAccountId,
            debit: code.agencyPayments(info.accountId), credit: code.cw(info.accountId, info.subAccountId), amount: o.amount,
            paymentAccount: `pa_${info.accountId}`, paymentRef: o.paymentRef, liabilityHolder: 'agency', principalKind: o.actor.kind, principalId: o.actor.id,
          },
        },
      ]);
    });
  }

  async promoGrant(o: { accountId: string; amount: Millionths; opId: string; actor: Principal; reason?: string }): Promise<boolean> {
    const acct = await this.account(o.accountId);
    const fresh = await withTx(this.pool, async (tx) => {
      await this.lockAccount(tx, acct);
      const by = { principalKind: o.actor.kind, principalId: o.actor.id, reason: o.reason ?? null };
      return this.postNow(tx, [
        { p: { opKey: `${o.opId}:usd`, ledger: USD, kind: 'promo-grant', accountId: o.accountId, debit: code.promoExpense, credit: code.wallet(o.accountId), amount: o.amount, ...by } },
        { p: { opKey: `${o.opId}:promo`, ledger: PROMO, kind: 'promo-grant', accountId: o.accountId, debit: code.promoIssued, credit: code.promo(o.accountId), amount: o.amount, ...by } },
      ]);
    });
    await this.coverShortSlices(o.accountId);
    return fresh;
  }

  transferBetweenAccounts(): never {
    throw new WalletRefusal('no_transfers_between_accounts', 'Wallet money cannot be moved to another Account');
  }

  requestRefund(): never {
    throw new WalletRefusal('top_ups_final', 'Top-ups are final: Wallet money is not refunded');
  }

  async creditUsage(o: { subAccountId: string; accountId?: string; opId: string }): Promise<boolean> {
    const info = await this.sub(o.subAccountId, o.accountId);
    const a = info.accountId;
    const sub = info.subAccountId;
    return withTx(this.pool, async (tx) => {
      await this.lockSub(tx, info);
      const used = await tx.q<{ outcome: string }>(`select outcome from wallet.usage_event where sub_account_id = $1 and account_id = $2 and op_id = $3`, [sub, a, o.opId]);
      if (!['settled', 'charged', 'charged_late'].includes(used[0]?.outcome ?? '')) return false;
      const credited = await tx.q(`select 1 from wallet.line where sub_account_id = $1 and account_id = $2 and op_id = $3 and kind = 'credit' limit 1`, [sub, a, o.opId]);
      if (credited.length > 0) return true;
      const charged = await tx.q<{ ledger: string; item: string | null; debit: string; credit: string; amount: string }>(
        `select l.ledger, l.item, d.code as debit, c.code as credit, l.amount::text as amount from wallet.line l
           join wallet.ledger_account d on d.id = l.debit_account_id join wallet.ledger_account c on c.id = l.credit_account_id
          where l.sub_account_id = $1 and l.account_id = $2 and l.op_id = $3 and l.kind in ('charge', 'settle') order by l.seq`,
        [sub, a, o.opId],
      );
      const back = charged.map((l): LineSpec => ({
        ledger: l.ledger,
        kind: 'credit',
        item: l.item,
        debit: l.credit,
        credit: l.debit === code.held(a, sub) ? code.slice(a, sub) : l.debit === code.cwHeld(a, sub) ? code.cw(a, sub) : l.debit,
        amount: BigInt(l.amount),
        opId: o.opId,
      }));
      if (back.length === 0) return false;
      await this.applyGroups(tx, [{ lines: back, cause: 'credit', limit: () => null }]);
      await this.writeLines(tx, a, sub, back);
      return true;
    });
  }

  async reversal(o: { accountId: string; item: string; amount: Millionths; opId: string; actor: Principal; approvedBy: string | null; reason: string }): Promise<boolean> {
    return this.reversals({ accountId: o.accountId, items: [{ item: o.item, amount: o.amount, opId: o.opId }], actor: o.actor, approvedBy: o.approvedBy, reason: o.reason });
  }

  async reversals(o: { accountId: string; items: { item: string; amount: Millionths; opId: string }[]; actor: Principal; approvedBy: string | null; reason: string; requestId?: string }): Promise<boolean> {
    if (o.actor.kind !== 'operator') throw new WalletRefusal('operators_only', 'Only an Operator can reverse a charge');
    if (!o.approvedBy) throw new WalletRefusal('approval_required', "A reversal needs the Account's approval");
    const acct = await this.account(o.accountId);
    const byItem = new Map<string, Millionths>();
    for (const x of o.items) byItem.set(x.item, (byItem.get(x.item) ?? 0n) + x.amount);
    const reversed = await withTx(this.pool, async (tx) => {
      await this.lockAccount(tx, acct);
      for (const [item, amount] of byItem) {
        const charged = await tx.one<{ net: string }>(
          `select (coalesce(sum(case when t.credit_account_id = a.id then t.amount else 0 end), 0)
                 - coalesce(sum(case when t.debit_account_id = a.id and t.kind = 'reversal' then t.amount else 0 end), 0))::text as net
             from wallet.transfer t join wallet.ledger_account a on a.code = $2 and a.id in (t.credit_account_id, t.debit_account_id)
            where t.account_id = $1`,
          [o.accountId, code.usage(item)],
        );
        if (amount > BigInt(charged.net)) {
          throw new WalletRefusal('reversal_too_large', `Only ${formatMinor(BigInt(charged.net), 6)} was charged for ${item}`, { charged: charged.net });
        }
      }
      const posted = await this.postNow(
        tx,
        o.items.map((x) => ({
          p: {
            opKey: x.opId, ledger: USD, kind: 'reversal', item: x.item, accountId: o.accountId, debit: code.usage(x.item), credit: code.wallet(o.accountId), amount: x.amount,
            principalKind: o.actor.kind, principalId: o.actor.id, reason: `${o.reason}; approved by ${o.approvedBy}`,
          },
        })),
      );
      if (o.requestId !== undefined) {
        await tx.q(`update wallet.reversal_request set state = 'applied', answered_at = $3 where account_id = $1 and id = $2 and state = 'requested'`, [o.accountId, o.requestId, this.now()]);
      }
      return posted;
    });
    await this.coverShortSlices(o.accountId);
    return reversed;
  }

  private async refundCap(tx: Parameters<Parameters<typeof withTx>[1]>[0], acct: Awaited<ReturnType<Wallet['account']>>, accountId: string, paymentRef: string) {
    const o = { accountId, paymentRef };
    const ar = await this.lockAccount(tx, acct);
    const slices = await tx.q<{ sub_account_id: string }>(
      `select sub_account_id from wallet.balance_row where account_id = $1 and kind = 'slice' order by sub_account_id`,
      [o.accountId],
    );
    for (const x of slices) {
      tx.touch('slice', x.sub_account_id);
      await this.sub(x.sub_account_id, o.accountId, tx);
    }
    const locked = await tx.q<{ sub_account_id: string; available: string }>(
      `select sub_account_id, available::text from wallet.balance_row where account_id = $1 and kind = 'slice' order by sub_account_id for update`,
      [o.accountId],
    );
    const deferred = await tx.one<{ t: string }>(`select coalesce(sum(slice_amount), 0)::text as t from wallet.deferred_charge where account_id = $1 and applied_at is null`, [o.accountId]);
    const sliceAvail = locked.reduce((t, x) => t + BigInt(x.available), 0n) - BigInt(deferred.t);
    const promo = await this.promoNumbers(tx, o.accountId);
    const unspentPromo = this.unspentPromo(promo);
    const pay = await tx.one<{ paid: string; refunded: string }>(
      `select coalesce(sum(amount) filter (where kind = 'topup'), 0)::text as paid,
            (coalesce(sum(amount) filter (where kind in ('refund-request', 'provider-refund', 'provider-refund-spent')), 0) - coalesce(sum(amount) filter (where kind = 'refund-failed'), 0))::text as refunded
         from wallet.transfer where account_id = $1 and payment_ref = $2`,
      [o.accountId, o.paymentRef],
    );
    if (BigInt(pay.paid) === 0n) throw new WalletRefusal('unknown_payment', `No top-up of this Account was paid by ${o.paymentRef}`);
    const cap = min(ar.available + sliceAvail - unspentPromo, BigInt(pay.paid) - BigInt(pay.refunded));
    return { ar, locked, cap };
  }

  async refundableLeft(o: { accountId: string; paymentRef: string }): Promise<Millionths> {
    const acct = await this.account(o.accountId);
    return withTx(this.pool, async (tx) => max(0n, (await this.refundCap(tx, acct, o.accountId, o.paymentRef)).cap));
  }

  async refundLegal(o: { accountId: string; amount: Millionths; opId: string; paymentRef: string; actor: Principal; legalReason: string; askKey?: string; entryTenant?: object }): Promise<{ posted: boolean; max: Millionths }> {
    if (o.actor.kind !== 'operator') throw new WalletRefusal('operators_only', 'Only an Operator can make a refund, and only where the law requires it');
    if (!o.legalReason.trim()) throw new WalletRefusal('legal_reason_required', 'A refund needs the legal reason that requires it');
    const acct = await this.account(o.accountId);
    return withTx(this.pool, async (tx) => {
      const { ar, locked, cap } = await this.refundCap(tx, acct, o.accountId, o.paymentRef);
      const most = max(0n, roundDownToMinor(cap, this.cfg.currencyDecimals));
      const asked = await tx.q<{ account_id: string | null; payment_ref: string | null; amount: string }>(
        `select account_id, payment_ref, amount::text from wallet.transfer where op_key = $1 and kind = 'refund-request'`,
        [o.opId],
      );
      const was = asked[0];
      if (was) {
        if (was.account_id !== o.accountId) throw new WalletRefusal('unknown_payment', `No top-up of this Account was paid by ${o.paymentRef}`);
        return { posted: false, max: most };
      }
      if (o.amount > most || o.amount <= 0n) {
        throw new WalletRefusal('refund_too_large', `At most ${formatMinor(most, this.cfg.currencyDecimals)} can be refunded`, { max: s(most) });
      }
      const posts: { p: Posting; limit?: bigint | null }[] = [];
      let have = ar.available;
      for (const x of locked) {
        if (have >= o.amount) break;
        const amount = BigInt(x.available);
        if (amount <= 0n) continue;
        posts.push({
          p: { opKey: `${o.opId}:return:${x.sub_account_id}`, ledger: USD, kind: 'return', accountId: o.accountId, subAccountId: x.sub_account_id, debit: code.slice(o.accountId, x.sub_account_id), credit: code.wallet(o.accountId), amount },
          limit: 0n,
        });
        have += amount;
      }
      posts.push({
        p: {
          opKey: o.opId, ledger: USD, kind: 'refund-request', accountId: o.accountId, debit: code.wallet(o.accountId), credit: code.refundsDue, amount: o.amount,
          paymentRef: o.paymentRef, paymentAccount: 'pa_ours', principalKind: o.actor.kind, principalId: o.actor.id, reason: o.legalReason,
        },
        limit: 0n,
      });
      const posted = await this.postNow(tx, posts);
      if (posted) {
        await tx.q(
          `insert into wallet.refund_request (op_key, account_id, payment_ref, amount, ask_key, created_at, entry_tenant, entry_owed) values ($1, $2, $3, $4, $5, $6, $7::jsonb, $7::jsonb is not null) on conflict (op_key) do nothing`,
          [o.opId, o.accountId, o.paymentRef, s(o.amount), o.askKey ?? o.opId, this.now(), o.entryTenant === undefined ? null : JSON.stringify(o.entryTenant)],
        );
      }
      return { posted, max: most };
    });
  }

  async refundSetAside(opKey: string): Promise<{ amount: Millionths; paymentRef: string | null; legalReason: string | null } | null> {
    const r = await this.pool.query<{ payment_ref: string | null; amount: string; reason: string | null }>(`select payment_ref, amount::text, reason from wallet.transfer where op_key = $1 and kind = 'refund-request'`, [opKey]);
    const row = r.rows[0];
    return row ? { amount: BigInt(row.amount), paymentRef: row.payment_ref, legalReason: row.reason } : null;
  }

  async refundRequest(opKey: string): Promise<RefundRequest | null> {
    const r = await this.pool.query<RefundRequestRow>(`select ${REFUND_COLUMNS} from wallet.refund_request where op_key = $1`, [opKey]);
    return r.rows[0] ? refundRequestOf(r.rows[0]) : null;
  }

  async refundsToAsk(o: { askedBefore: Date; since: Date; limit?: number }): Promise<RefundRequest[]> {
    const r = await this.pool.query<RefundRequestRow>(
      `select ${REFUND_COLUMNS} from wallet.refund_request
        where state = 'requested' and ask_key is not null and (created_at >= $2 or provider_refund_id is not null) and (asked_at is null or asked_at < $1)
        order by created_at limit $3`,
      [o.askedBefore, o.since, o.limit ?? 100],
    );
    return r.rows.map(refundRequestOf);
  }

  async refundsPastAsking(o: { since: Date; limit?: number }): Promise<RefundRequest[]> {
    const r = await this.pool.query<RefundRequestRow>(
      `update wallet.refund_request set alerted_at = $2
        where op_key in (select op_key from wallet.refund_request
                          where state = 'requested' and alerted_at is null and (ask_key is null or created_at < $1)
                          order by created_at limit $3)
        returning ${REFUND_COLUMNS}`,
      [o.since, this.now(), o.limit ?? 100],
    );
    return r.rows.map(refundRequestOf);
  }

  async refundPending(opKey: string, providerRefundId: string): Promise<void> {
    await this.pool.query(`update wallet.refund_request set provider_refund_id = coalesce(provider_refund_id, $2) where op_key = $1 and state = 'requested'`, [opKey, providerRefundId]);
  }

  async refundAsked(opKey: string): Promise<void> {
    await this.pool.query(`update wallet.refund_request set asks = asks + 1, asked_at = $2 where op_key = $1`, [opKey, this.now()]);
  }

  async refundResult(o: { accountId: string; amount: Millionths; opId: string; paymentRef: string; paid: boolean; refund?: string; providerRefundId?: string }): Promise<'applied' | 'same'> {
    const acct = await this.account(o.accountId);
    const named = o.refund ?? /^(.+):(paid|failed)$/.exec(o.opId)?.[1] ?? null;
    const credited = { back: false };
    try {
      const out = await withTx(this.pool, async (tx) => {
        await this.lockAccount(tx, acct);
        const done = await tx.q(`select 1 from wallet.transfer where op_key = $1`, [o.opId]);
        if (done.length) return 'same' as const;
        const found = await tx.q<RefundRequestRow>(
          `select ${REFUND_COLUMNS} from wallet.refund_request
            where account_id = $1 and payment_ref = $2 and (op_key = $3 or provider_refund_id = $4)
            order by (op_key = $3) desc limit 1 for update`,
          [o.accountId, o.paymentRef, named, o.providerRefundId ?? null],
        );
        const r = found[0];
        if (!r) throw new WalletRefusal('no_open_refund', `No refund of ${formatMinor(o.amount, 6)} is open for ${o.paymentRef}`, { open: '0' });
        if (r.state !== 'requested' && (r.state === 'paid') === o.paid) return 'same' as const;
        if (r.state !== 'requested' && !(r.state === 'paid' && !o.paid)) {
          throw new WalletRefusal('no_open_refund', `The refund ${r.op_key} was already ${r.state}`, { open: '0' });
        }
        if (o.amount !== BigInt(r.amount)) {
          throw new WalletRefusal('no_open_refund', `The refund ${r.op_key} is for ${formatMinor(BigInt(r.amount), 6)}, not ${formatMinor(o.amount, 6)}`, { open: r.amount });
        }
        if (r.state === 'paid') {
          await tx.q(`update wallet.refund_request set state = 'failed', provider_refund_id = coalesce(provider_refund_id, $2), answered_at = $3 where op_key = $1`, [r.op_key, o.providerRefundId ?? null, this.now()]);
          await this.postNow(tx, [{ p: { opKey: o.opId, ledger: USD, kind: 'refund-failed', accountId: o.accountId, debit: code.stripeOurs, credit: code.wallet(o.accountId), amount: o.amount, paymentRef: o.paymentRef } }]);
          await this.alert(tx, 'refund_failed_after_paid', o.accountId, null, { op: r.op_key, paymentRef: o.paymentRef, amount: s(o.amount), refund: o.providerRefundId ?? r.provider_refund_id ?? '' });
          credited.back = true;
          return 'applied' as const;
        }
        await tx.q(`update wallet.refund_request set state = $2, provider_refund_id = coalesce(provider_refund_id, $3), answered_at = $4 where op_key = $1`, [
          r.op_key,
          o.paid ? 'paid' : 'failed',
          o.providerRefundId ?? null,
          this.now(),
        ]);
        if (o.paid) {
          await post(tx, this.accounts, { opKey: o.opId, ledger: USD, kind: 'refund-paid', accountId: o.accountId, debit: code.refundsDue, credit: code.stripeOurs, amount: o.amount, paymentRef: o.paymentRef }, this.now().toISOString());
          return 'applied' as const;
        }
        await this.postNow(tx, [{ p: { opKey: o.opId, ledger: USD, kind: 'refund-failed', accountId: o.accountId, debit: code.refundsDue, credit: code.wallet(o.accountId), amount: o.amount, paymentRef: o.paymentRef } }]);
        credited.back = true;
        return 'applied' as const;
      });
      if (credited.back) await this.coverShortSlices(o.accountId);
      return out;
    } catch (e) {
      if (e instanceof WalletRefusal) {
        await this.alert(null, 'refund_result_unmatched', o.accountId, null, { paymentRef: o.paymentRef, amount: s(o.amount), paid: String(o.paid), op: o.opId, refund: named ?? o.providerRefundId ?? '' });
      }
      throw e;
    }
  }

  private async disputedOf(tx: Tx, paymentRef: string, ledger: string): Promise<{ disputable: bigint; disputed: bigint; feeTaken: boolean }> {
    const r = await tx.one<{ paid: string; refunded: string; disputed: string; fees: number }>(
      `select coalesce(sum(amount) filter (where kind in ('topup', 'client-topup')), 0)::text as paid,
              (coalesce(sum(amount) filter (where kind in ('refund-request', 'provider-refund', 'provider-refund-spent')), 0) - coalesce(sum(amount) filter (where kind = 'refund-failed'), 0))::text as refunded,
              (coalesce(sum(amount) filter (where kind = 'dispute'), 0) - coalesce(sum(amount) filter (where kind = 'dispute-won'), 0))::text as disputed,
              count(*) filter (where kind = 'dispute-fee')::int as fees
         from wallet.transfer where payment_ref = $1 and ledger = $2`,
      [paymentRef, ledger],
    );
    return { disputable: BigInt(r.paid) - BigInt(r.refunded), disputed: BigInt(r.disputed), feeTaken: r.fees > 0 };
  }

  private async disputeTake(tx: Tx, held: { disputable: bigint; disputed: bigint }, o: { amount: Millionths; paymentRef: string; refund?: boolean }, accountId: string, subAccountId: string | null): Promise<bigint> {
    if (o.refund) return min(o.amount, held.disputable - held.disputed);
    if (o.amount > held.disputable) {
      await this.alert(tx, 'dispute_above_payment', accountId, subAccountId, { paymentRef: o.paymentRef, amount: s(o.amount), disputable: s(held.disputable) });
    }
    return min(o.amount, held.disputable) - held.disputed;
  }

  private async holdEarlyWin(tx: Tx, o: { opId: string; paymentRef: string; amount: Millionths }, ledger: string, accountId: string, subAccountId: string | null): Promise<boolean> {
    const ever = await tx.q(`select 1 from wallet.transfer where payment_ref = $1 and ledger = $2 and kind = 'dispute' limit 1`, [o.paymentRef, ledger]);
    if (ever.length > 0 || o.amount <= 0n) return false;
    await tx.q(
      `insert into wallet.dispute_win_held (op_key, payment_ref, ledger, account_id, sub_account_id, amount, received_at) values ($1, $2, $3, $4, $5, $6, $7) on conflict (op_key) do nothing`,
      [o.opId, o.paymentRef, ledger, accountId, subAccountId, s(o.amount), this.now()],
    );
    return true;
  }

  private async earlyWinsBack(tx: Tx, accountId: string, paymentRef: string, ledger: string, amount: bigint): Promise<bigint> {
    const won = await tx.q<{ t: string | null }>(
      `with w as (update wallet.dispute_win_held set applied_at = $4
                   where account_id = $1 and payment_ref = $2 and ledger = $3 and applied_at is null and op_key not like 'dispute-won:%' returning amount)
       select sum(amount)::text as t from w`,
      [accountId, paymentRef, ledger, this.now()],
    );
    return min(BigInt(won[0]?.t ?? '0'), max(0n, amount));
  }

  private async oneDispute(tx: Tx, dispute: string, ledger: string): Promise<{ took: bigint; won: bigint; winHeld: boolean }> {
    const r = await tx.one<{ took: string; won: string; held: boolean }>(
      `select coalesce((select amount from wallet.transfer where op_key = $1 and ledger = $3), 0)::text as took,
              coalesce((select amount from wallet.transfer where op_key = $2 and ledger = $3), 0)::text as won,
              exists (select 1 from wallet.dispute_win_held where op_key = $2 and ledger = $3) as held`,
      [disputeKey(dispute), disputeWonKey(dispute), ledger],
    );
    return { took: BigInt(r.took), won: BigInt(r.won), winHeld: r.held };
  }

  private async legacyDispute(tx: Tx, paymentRef: string, ledger: string): Promise<{ took: bigint; holds: bigint }> {
    const r = await tx.one<{ took: string; won: string }>(
      `select coalesce(sum(amount) filter (where kind = 'dispute'), 0)::text as took, coalesce(sum(amount) filter (where kind = 'dispute-won'), 0)::text as won
         from wallet.transfer where payment_ref = $1 and ledger = $2 and kind in ('dispute', 'dispute-won') and reason is null`,
      [paymentRef, ledger],
    );
    return { took: BigInt(r.took), holds: BigInt(r.took) - BigInt(r.won) };
  }

  private async oneDisputeTakes(tx: Tx, o: { amount: Millionths; paymentRef: string; dispute: string }, held: { disputable: bigint; disputed: bigint }, ledger: string, accountId: string, subAccountId: string | null): Promise<bigint | null> {
    const one = await this.oneDispute(tx, o.dispute, ledger);
    if (one.took > 0n) return null;
    if (one.winHeld) {
      await tx.q(`update wallet.dispute_win_held set applied_at = coalesce(applied_at, $2) where op_key = $1`, [disputeWonKey(o.dispute), this.now()]);
      return 0n;
    }
    const legacy = await this.legacyDispute(tx, o.paymentRef, ledger);
    if (legacy.holds > 0n && legacy.took === o.amount) return null;
    if (o.amount > held.disputable) {
      await this.alert(tx, 'dispute_above_payment', accountId, subAccountId, { paymentRef: o.paymentRef, amount: s(o.amount), disputable: s(held.disputable) });
    }
    return min(o.amount, max(0n, held.disputable - held.disputed));
  }

  private async oneDisputeWon(tx: Tx, o: { amount: Millionths; paymentRef: string; dispute: string }, ledger: string, accountId: string, subAccountId: string | null): Promise<{ amount: bigint; legacy: boolean } | null> {
    const one = await this.oneDispute(tx, o.dispute, ledger);
    if (one.took === 0n) {
      const legacy = await this.legacyDispute(tx, o.paymentRef, ledger);
      if (legacy.holds > 0n && legacy.took === o.amount) return { amount: legacy.holds, legacy: true };
      if (o.amount > 0n) {
        await tx.q(
          `insert into wallet.dispute_win_held (op_key, payment_ref, ledger, account_id, sub_account_id, amount, received_at) values ($1, $2, $3, $4, $5, $6, $7) on conflict (op_key) do nothing`,
          [disputeWonKey(o.dispute), o.paymentRef, ledger, accountId, subAccountId, s(o.amount), this.now()],
        );
      }
      return null;
    }
    return { amount: max(0n, one.took - one.won), legacy: false };
  }

  async disputePlatform(o: { accountId: string; amount: Millionths; fee: Millionths; opId: string; paymentRef: string; won?: boolean; refund?: boolean; dispute?: string }): Promise<{ accountRow: Millionths; paused: boolean }> {
    const acct = await this.account(o.accountId);
    if (o.won) return this.disputePlatformWon(acct, o);
    const kind = o.refund ? 'provider-refund' : 'dispute';
    const own = o.refund ? undefined : o.dispute;
    return withTx(this.pool, async (tx) => {
      const ar = await this.lockAccount(tx, acct);
      if ((o.refund || own !== undefined) && (await tx.q(`select 1 from wallet.transfer where op_key = $1`, [o.opId])).length > 0) return { accountRow: ar.available, paused: ar.paused };
      const slices = await tx.q<{ sub_account_id: string }>(
        `select sub_account_id from wallet.balance_row where account_id = $1 and kind = 'slice' order by sub_account_id`,
        [o.accountId],
      );
      for (const x of slices) {
        tx.touch('slice', x.sub_account_id);
        await this.sub(x.sub_account_id, o.accountId, tx);
      }
      const locked = await tx.q<{ sub_account_id: string; available: string; reserved: string }>(
        `select sub_account_id, available::text, reserved::text from wallet.balance_row where account_id = $1 and kind = 'slice' order by sub_account_id for update`,
        [o.accountId],
      );
      const held = await this.disputedOf(tx, o.paymentRef, USD);
      const ownTakes = own === undefined ? 0n : await this.oneDisputeTakes(tx, { ...o, dispute: own }, held, USD, o.accountId, null);
      if (ownTakes === null) return { accountRow: ar.available, paused: ar.paused };
      const taken = own === undefined ? await this.disputeTake(tx, held, o, o.accountId, null) : ownTakes;
      const amount = o.refund || own !== undefined ? taken : taken - (await this.earlyWinsBack(tx, o.accountId, o.paymentRef, USD, taken));
      const feeDue = own !== undefined || !held.feeTaken;
      if (amount <= 0n) {
        if ((taken > 0n || own !== undefined) && o.fee > 0n && feeDue) {
          await this.postNow(tx, [{ p: { opKey: `${o.opId}:fee`, ledger: USD, kind: 'dispute-fee', accountId: o.accountId, debit: code.disputeFees, credit: code.stripeOurs, amount: o.fee, paymentRef: o.paymentRef } }]);
        }
        return { accountRow: ar.available, paused: ar.paused };
      }
      const balance = ar.available + locked.reduce((t, x) => t + BigInt(x.available) + BigInt(x.reserved), 0n);
      const negative = balance - amount < 0n;
      const posts: { p: Posting; limit?: bigint | null; cause?: string }[] = [];
      let row = ar.available;
      for (const x of locked) {
        const av = BigInt(x.available);
        if (av <= 0n) continue;
        if (!negative && row - amount >= 0n) break;
        const take = negative ? av : min(av, amount - row);
        posts.push({
          p: { opKey: `${o.opId}:return:${x.sub_account_id}`, ledger: USD, kind: 'return', accountId: o.accountId, subAccountId: x.sub_account_id, debit: code.slice(o.accountId, x.sub_account_id), credit: code.wallet(o.accountId), amount: take },
          limit: 0n,
        });
        row += take;
      }
      if (posts.length) await this.postNow(tx, posts);
      if (row - amount < 0n) await tx.q(`update wallet.balance_row set paused = true where id = $1`, [acct.row]);
      const after: { p: Posting; limit?: bigint | null; cause?: string }[] = [
        {
          p: { opKey: o.opId, ledger: USD, kind, accountId: o.accountId, debit: code.wallet(o.accountId), credit: code.stripeOurs, amount, paymentAccount: 'pa_ours', paymentRef: o.paymentRef, ...(own === undefined ? {} : { reason: ownReason(own) }) },
          cause: kind,
        },
      ];
      if (o.fee > 0n && feeDue) after.push({ p: { opKey: `${o.opId}:fee`, ledger: USD, kind: 'dispute-fee', accountId: o.accountId, debit: code.disputeFees, credit: code.stripeOurs, amount: o.fee, paymentRef: o.paymentRef } });
      await this.postNow(tx, after);
      await this.stopAutoRecharge(tx, o.accountId, null, o.refund ? 'was refunded at the payment provider' : 'was disputed');
      return { accountRow: row - amount, paused: row - amount < 0n };
    });
  }

  private async stopAutoRecharge(tx: Tx, accountId: string, subAccountId: string | null, what: string): Promise<void> {
    const again = subAccountId === null ? 'once the card on file is replaced in billing' : "once the client's card is replaced (wallet.billing-card.set)";
    await tx.q(
      `update wallet.auto_recharge set stopped_for = 'disputed', stopped_reason = $3, stopped_at = $4,
              stopped_card_version = case when $2::uuid is null then null else (select c.version from wallet.billing_card c where c.sub_account_id = $2::uuid and c.account_id = $1) end
        where account_id = $1 and sub_account_id is not distinct from $2::uuid and is_on`,
      [accountId, subAccountId, `Automatic top-up stopped: a top-up of this Wallet ${what} and was taken back, so the card is not charged again on its own. It starts again ${again}, or when automatic top-up is saved again.`, this.now()],
    );
  }

  private async disputePlatformWon(acct: AccountInfo, o: { accountId: string; amount: Millionths; opId: string; paymentRef: string; dispute?: string }): Promise<{ accountRow: Millionths; paused: boolean }> {
    const r = await withTx(this.pool, async (tx) => {
      const ar = await this.lockAccount(tx, acct);
      let amount: bigint;
      let reason: string | null = null;
      if (o.dispute !== undefined) {
        const back = await this.oneDisputeWon(tx, { ...o, dispute: o.dispute }, USD, o.accountId, null);
        if (back === null) return { accountRow: ar.available, paused: ar.paused };
        amount = back.amount;
        reason = back.legacy ? null : ownReason(o.dispute);
      } else {
        if (await this.holdEarlyWin(tx, o, USD, o.accountId, null)) return { accountRow: ar.available, paused: ar.paused };
        amount = min(o.amount, (await this.disputedOf(tx, o.paymentRef, USD)).disputed);
      }
      if (amount > 0n) {
        await this.postNow(tx, [
          { p: { opKey: o.opId, ledger: USD, kind: 'dispute-won', accountId: o.accountId, debit: code.stripeOurs, credit: code.wallet(o.accountId), amount, paymentAccount: 'pa_ours', paymentRef: o.paymentRef, reason }, cause: 'dispute' },
        ]);
      }
      const after = await tx.one<{ available: string; paused: boolean }>(
        `update wallet.balance_row set paused = paused and available < 0 where id = $1 returning available::text, paused`,
        [acct.row],
      );
      return { accountRow: BigInt(after.available), paused: after.paused };
    });
    await this.coverShortSlices(o.accountId);
    return r;
  }

  async disputeClient(o: { subAccountId: string; accountId?: string; amount: Millionths; opId: string; paymentRef: string; won?: boolean; refund?: boolean; dispute?: string }): Promise<void> {
    const info = await this.prepared(o.subAccountId, o.accountId);
    if (!info.subRow || !info.ledger) throw new WalletRefusal('no_sub_account_wallet', 'This Sub-account has no Sub-account Wallet');
    const ledger = info.ledger;
    const a = info.accountId;
    if (o.refund) await this.accounts.ensure(this.pool, { code: code.refundedOutside(a), ledger, type: 'agency_expense', accountId: a, liabilityHolder: 'agency' });
    await withTx(this.pool, async (tx) => {
      tx.touch('sub_wallet', info.subAccountId);
      const locked = await tx.one<{ available: string; purged: boolean }>(
        `select b.available::text, not exists (select 1 from public.sub_accounts s where s.account_id = b.account_id and s.id = b.sub_account_id and s.purged_at is null) as purged
           from wallet.balance_row b where b.id = $1 for update of b`,
        [info.subRow],
      );
      const own = o.refund ? undefined : o.dispute;
      if ((o.refund || (own !== undefined && !o.won)) && (await tx.q(`select 1 from wallet.transfer where op_key = $1`, [o.opId])).length > 0) return;
      if (o.won && own === undefined && (await this.holdEarlyWin(tx, o, ledger, a, o.subAccountId))) return;
      const held = await this.disputedOf(tx, o.paymentRef, ledger);
      const ownWon = own !== undefined && o.won ? await this.oneDisputeWon(tx, { ...o, dispute: own }, ledger, a, o.subAccountId) : undefined;
      if (ownWon === null) return;
      const ownAmount = own === undefined ? 0n : ownWon !== undefined ? ownWon.amount : await this.oneDisputeTakes(tx, { ...o, dispute: own }, held, ledger, a, o.subAccountId);
      if (ownAmount === null) return;
      const reason = own === undefined || ownWon?.legacy === true ? null : ownReason(own);
      const taken = own !== undefined ? (o.won ? 0n : ownAmount) : o.won ? 0n : await this.disputeTake(tx, held, o, a, o.subAccountId);
      const refunded = locked.purged ? min(taken, max(0n, BigInt(locked.available))) : taken;
      const amount =
        own !== undefined ? ownAmount : o.won ? min(o.amount, held.disputed) : o.refund ? refunded : taken - (await this.earlyWinsBack(tx, a, o.paymentRef, ledger, taken));
      const spent = o.refund && !o.won ? taken - refunded : 0n;
      if (spent > 0n) {
        await this.postNow(tx, [
          { p: { opKey: `${o.opId}:spent`, ledger, kind: 'provider-refund-spent', accountId: a, subAccountId: o.subAccountId, debit: code.refundedOutside(a), credit: code.agencyPayments(a), amount: spent, paymentAccount: `pa_${a}`, paymentRef: o.paymentRef } },
        ]);
      }
      if (amount <= 0n) return;
      const kind = o.refund ? 'provider-refund' : 'dispute';
      const p: Posting = o.won
        ? { opKey: o.opId, ledger, kind: 'dispute-won', accountId: a, subAccountId: o.subAccountId, debit: code.agencyPayments(a), credit: code.cw(a, o.subAccountId), amount, paymentAccount: `pa_${a}`, paymentRef: o.paymentRef, reason }
        : { opKey: o.opId, ledger, kind, accountId: a, subAccountId: o.subAccountId, debit: code.cw(a, o.subAccountId), credit: code.agencyPayments(a), amount, paymentAccount: `pa_${a}`, paymentRef: o.paymentRef, reason };
      await this.postNow(tx, [{ p, cause: o.won ? 'dispute' : kind }]);
      if (!o.won) await this.stopAutoRecharge(tx, a, o.subAccountId, o.refund ? 'was refunded at the payment provider' : 'was disputed');
    });
  }

  async disputeByPayment(o: { paymentRef: string; amount: Millionths; fee: Millionths; opId: string; won?: boolean; refund?: boolean; dispute?: string }): Promise<'platform' | 'client' | 'unmatched'> {
    const f = await this.pool.query<{ kind: string; account_id: string; sub_account_id: string | null }>(
      `select kind, account_id, sub_account_id from wallet.transfer where payment_ref = $1 and kind in ('topup', 'client-topup') limit 1`,
      [o.paymentRef],
    );
    const fund = f.rows[0];
    if (!fund) {
      await this.alert(null, 'dispute_unmatched', null, null, { paymentRef: o.paymentRef, amount: s(o.amount) });
      return 'unmatched';
    }
    if (fund.kind === 'client-topup' && fund.sub_account_id) {
      await this.disputeClient({ subAccountId: fund.sub_account_id, accountId: fund.account_id, amount: o.amount, opId: o.opId, paymentRef: o.paymentRef, ...(o.won ? { won: true } : {}), ...(o.refund ? { refund: true } : {}), ...(o.dispute === undefined ? {} : { dispute: o.dispute }) });
      return 'client';
    }
    await this.disputePlatform({ accountId: fund.account_id, amount: o.amount, fee: o.fee, opId: o.opId, paymentRef: o.paymentRef, ...(o.won ? { won: true } : {}), ...(o.refund ? { refund: true } : {}), ...(o.dispute === undefined ? {} : { dispute: o.dispute }) });
    return 'platform';
  }

  async reconcileProvider(o: { provider: string; day: string; records: { ref: string; cost: Millionths }[]; opKey: string }): Promise<{ adjust: Millionths; absorbed: Millionths; missing: string[] }> {
    const ours = await this.pool.query<{ provider_ref: string; item: string; price_version: number; quantity: string; quantity_out: string }>(
      `select provider_ref, item, price_version, quantity::text, quantity_out::text from wallet.usage_event
        where provider = $1 and happened_at >= $2::date and happened_at < $2::date + 1 and provider_ref is not null
          and outcome in ('settled', 'charged', 'charged_late', 'deferred')`,
      [o.provider, o.day],
    );
    const byRef = new Map(ours.rows.map((r) => [r.provider_ref, r]));
    let adjust = 0n;
    let absorbed = 0n;
    const seen = new Set<string>();
    const unattributed: string[] = [];
    for (const rec of o.records) {
      const u = byRef.get(rec.ref);
      if (!u) {
        absorbed += rec.cost;
        unattributed.push(rec.ref);
        continue;
      }
      seen.add(rec.ref);
      const booked = billedItems(u.item, BigInt(u.quantity), BigInt(u.quantity_out)).reduce((t, b) => t + this.prices.cost(b.item, b.units, u.price_version), 0n);
      adjust += rec.cost - booked;
    }
    const missing = [...byRef.keys()].filter((r) => !seen.has(r));
    await withTx(this.pool, async (tx) => {
      const now = this.now().toISOString();
      for (const ref of unattributed) {
        await tx.q(`insert into wallet.reconciliation_open (provider, provider_ref, day, reason) values ($1, $2, $3, 'unattributed') on conflict do nothing`, [o.provider, ref, o.day]);
      }
      for (const ref of missing) {
        await tx.q(`insert into wallet.reconciliation_open (provider, provider_ref, day, reason) values ($1, $2, $3, 'missing at provider') on conflict do nothing`, [o.provider, ref, o.day]);
      }
      if (adjust > 0n) await post(tx, this.accounts, { opKey: `${o.opKey}:cost-adjust`, ledger: USD, kind: 'cost-adjust', debit: code.cost(o.provider), credit: code.owed(o.provider), amount: adjust }, now);
      if (adjust < 0n) await post(tx, this.accounts, { opKey: `${o.opKey}:cost-adjust`, ledger: USD, kind: 'cost-adjust', debit: code.owed(o.provider), credit: code.cost(o.provider), amount: -adjust }, now);
      if (absorbed > 0n) await post(tx, this.accounts, { opKey: `${o.opKey}:absorb`, ledger: USD, kind: 'absorb', debit: code.unattributed, credit: code.owed(o.provider), amount: absorbed }, now);
      if (adjust !== 0n || absorbed > 0n || missing.length) {
        await this.alert(tx, 'reconciliation_mismatch', null, null, { provider: o.provider, day: o.day, adjust: s(adjust), absorbed: s(absorbed), missing: String(missing.length) });
      }
      await tx.q(
        `insert into wallet.reconciled_day (provider, day, op_key, adjust, absorbed, missing, ran_at) values ($1, $2, $3, $4, $5, $6, $7)
         on conflict (provider, day) do update set op_key = excluded.op_key, adjust = excluded.adjust, absorbed = excluded.absorbed, missing = excluded.missing, ran_at = excluded.ran_at`,
        [o.provider, o.day, o.opKey, s(adjust), s(absorbed), missing.length, now],
      );
    });
    return { adjust, absorbed, missing };
  }

  async feeCharges(provider: string, from: string, to: string): Promise<{ subAccountId: string; item: string; day: string; cost: Millionths }[]> {
    const r = await this.pool.query<{ sub_account_id: string; item: string; day: string; price_version: number; quantity: string; quantity_out: string }>(
      `select sub_account_id::text, item, to_char((happened_at at time zone 'UTC')::date, 'YYYY-MM-DD') as day, price_version, quantity::text, quantity_out::text
         from wallet.usage_event
        where provider = $1 and provider_ref is null and outcome in ('settled', 'charged', 'charged_late', 'deferred')
          and happened_at >= $2::date::timestamp at time zone 'UTC' and happened_at < ($3::date + 1)::timestamp at time zone 'UTC'
        order by happened_at, op_id`,
      [provider, from, to],
    );
    return r.rows.map((u) => ({
      subAccountId: u.sub_account_id,
      item: u.item,
      day: u.day,
      cost: billedItems(u.item, BigInt(u.quantity), BigInt(u.quantity_out)).reduce((t, b) => t + this.prices.cost(b.item, b.units, u.price_version), 0n),
    }));
  }

  async reconcileFees(o: { provider: string; day: string; differences: readonly { subAccountId: string; kind: string; billed: Millionths; booked: Millionths }[]; opKey: string }): Promise<void> {
    const provider = `${o.provider}:fees`;
    const adjust = o.differences.reduce((t, x) => t + x.billed - x.booked, 0n);
    await withTx(this.pool, async (tx) => {
      for (const x of o.differences) {
        await this.alert(tx, 'reconciliation_fee_mismatch', null, x.subAccountId, { provider, day: o.day, kind: x.kind, billed: s(x.billed), booked: s(x.booked), adjust: s(x.billed - x.booked) });
      }
      await tx.q(
        `insert into wallet.reconciled_day (provider, day, op_key, adjust, absorbed, missing, ran_at) values ($1, $2, $3, $4, 0, $5, $6)
         on conflict (provider, day) do update set op_key = excluded.op_key, adjust = excluded.adjust, absorbed = 0, missing = excluded.missing, ran_at = excluded.ran_at`,
        [provider, o.day, o.opKey, s(adjust), o.differences.length, this.now().toISOString()],
      );
    });
  }

  async lossCheck(o: { provider: string; day: string; records: { ref: string; cost: Millionths; parent?: string | null }[]; aggregate?: Millionths }): Promise<{ charges: number; belowCost: { ref: string; charged: Millionths; cost: Millionths; shortfall: Millionths }[]; unattributed: Millionths }> {
    const records = [...new Map(o.records.map((r) => [r.ref, r])).values()];
    const today = new Map(records.map((r) => [r.ref, r.cost]));
    const roots = [...new Set(records.map((r) => r.parent ?? r.ref))];
    const now = this.now();
    return withTx(this.pool, async (tx) => {
      if (records.length > 0) {
        await tx.q(
          `insert into wallet.loss_record (provider, ref, parent, day, cost) select $1, ref, parent, $2::date, cost from unnest($3::text[], $4::text[], $5::bigint[]) as t(ref, parent, cost)
           on conflict (provider, ref) do update set parent = excluded.parent, day = excluded.day, cost = excluded.cost`,
          [o.provider, o.day, records.map((r) => r.ref), records.map((r) => r.parent ?? null), records.map((r) => s(r.cost))],
        );
      }
      const kept = roots.length
        ? await tx.q<{ root: string; ref: string; cost: string }>(
            `select coalesce(parent, ref) as root, ref, cost::text from wallet.loss_record where provider = $1 and (ref = any($2::text[]) or parent = any($2::text[]))`,
            [o.provider, roots],
          )
        : [];
      const trees = new Map<string, { cost: bigint; refs: Set<string> }>();
      for (const r of kept) {
        const t = trees.get(r.root) ?? { cost: 0n, refs: new Set<string>([r.root]) };
        t.cost += BigInt(r.cost);
        t.refs.add(r.ref);
        trees.set(r.root, t);
      }
      const allRefs = [...new Set([...trees.values()].flatMap((t) => [...t.refs]))];
      const used = allRefs.length
        ? await tx.q<{ id: string; account_id: string; sub_account_id: string; op_id: string; provider_ref: string; item: string; price_version: number }>(
            `select id, account_id, sub_account_id, op_id, provider_ref, item, price_version from wallet.usage_event
              where provider = $1 and provider_ref = any($2::text[]) and outcome in ('settled', 'charged', 'charged_late', 'deferred', 'released')
              order by happened_at, id`,
            [o.provider, allRefs],
          )
        : [];
      const byRef = new Map<string, typeof used>();
      for (const u of used) byRef.set(u.provider_ref, [...(byRef.get(u.provider_ref) ?? []), u]);
      const charges = used.length
        ? await tx.q<{ id: string; charged: string }>(
            `select u.id,
                    (coalesce((select sum(case when l.kind = 'credit' then -l.amount else l.amount end) from wallet.line l where l.sub_account_id = u.sub_account_id and l.op_id = u.op_id and l.ledger = 'USD' and l.kind in ('settle', 'charge', 'credit')), 0)
                   + coalesce((select sum(d.slice_amount) from wallet.deferred_charge d where d.usage_event_id = u.id and d.applied_at is null), 0))::text as charged
               from wallet.usage_event u where u.id = any($1::uuid[])`,
            [used.map((u) => u.id)],
          )
        : [];
      const chargedOf = new Map(charges.map((c) => [c.id, BigInt(c.charged)]));
      let unattributed = o.aggregate ?? 0n;
      let counted = 0;
      const belowCost: { ref: string; charged: bigint; cost: bigint; shortfall: bigint }[] = [];
      for (const [root, t] of trees) {
        const funded = [...t.refs].flatMap((ref) => byRef.get(ref) ?? []);
        const uniq = [...new Map(funded.map((u) => [u.id, u])).values()];
        const first = uniq[0];
        if (first === undefined) {
          for (const ref of t.refs) {
            if (!today.has(ref)) continue;
            unattributed += today.get(ref) ?? 0n;
            await tx.q(`insert into wallet.reconciliation_open (provider, provider_ref, day, reason) values ($1, $2, $3, 'unattributed') on conflict do nothing`, [o.provider, ref, o.day]);
          }
          continue;
        }
        counted++;
        const charged = uniq.reduce((sum, u) => sum + (chargedOf.get(u.id) ?? 0n), 0n);
        const shortfall = t.cost > charged ? t.cost - charged : 0n;
        const row = await tx.one<{ alerted: string }>(
          `insert into wallet.loss_check (provider, provider_ref, day, account_id, sub_account_id, usage_id, item, price_version, refs, charged, cost, shortfall, first_seen, last_seen)
           values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)
           on conflict (provider, provider_ref) do update
             set usage_id = excluded.usage_id, item = excluded.item, price_version = excluded.price_version, refs = excluded.refs,
                 charged = excluded.charged, cost = excluded.cost, shortfall = excluded.shortfall, last_seen = excluded.last_seen
           returning alerted::text`,
          [o.provider, root, o.day, first.account_id, first.sub_account_id, first.id, first.item, first.price_version, t.refs.size, s(charged), s(t.cost), s(shortfall), now],
        );
        if (shortfall > 0n) belowCost.push({ ref: root, charged, cost: t.cost, shortfall });
        if (shortfall > BigInt(row.alerted)) {
          await this.alert(tx, 'charge_below_cost', first.account_id, first.sub_account_id, {
            provider: o.provider,
            ref: root,
            usageRef: first.provider_ref,
            op: first.op_id,
            day: o.day,
            item: first.item,
            priceVersion: String(first.price_version),
            charged: s(charged),
            cost: s(t.cost),
            shortfall: s(shortfall),
          });
          await tx.q(`update wallet.loss_check set alerted = $3 where provider = $1 and provider_ref = $2`, [o.provider, root, s(shortfall)]);
        }
      }
      await tx.q(
        `insert into wallet.loss_checked_day (provider, day, checked_at, records, charges, below_cost, unattributed) values ($1, $2, $3, $4, $5, $6, $7)
         on conflict (provider, day) do update set checked_at = excluded.checked_at, records = excluded.records, charges = excluded.charges,
           below_cost = excluded.below_cost, unattributed = excluded.unattributed`,
        [o.provider, o.day, now, records.length, counted, belowCost.length, s(unattributed)],
      );
      return { charges: counted, belowCost, unattributed };
    });
  }

  async balance(accountId: string): Promise<{ accountRow: Millionths; slicesAvailable: Millionths; reserved: Millionths; total: Millionths; paused: boolean }> {
    const b = await this.balanceOwing(accountId);
    return { accountRow: b.accountRow, slicesAvailable: b.slicesAvailable, reserved: b.reserved, total: b.total, paused: b.paused };
  }

  async owing(accountId: string): Promise<{ owed: Millionths; short: Millionths }> {
    const b = await this.balanceOwing(accountId);
    return { owed: b.owed, short: b.short };
  }

  async balanceOwing(accountId: string): Promise<{ accountRow: Millionths; slicesAvailable: Millionths; reserved: Millionths; owed: Millionths; short: Millionths; total: Millionths; paused: boolean }> {
    const r = await this.pool.query<{ row: string; av: string; res: string; owed: string; short: string; paused: boolean }>(
      `select coalesce(sum(b.available) filter (where b.kind = 'account'), 0)::text as row,
              coalesce(sum(b.available) filter (where b.kind = 'slice'), 0)::text as av,
              coalesce(sum(b.reserved) filter (where b.kind = 'slice'), 0)::text as res,
              coalesce(sum(o.owed), 0)::text as owed,
              coalesce(sum(greatest(0, coalesce(o.owed, 0) - b.available)) filter (where b.kind = 'slice'), 0)::text as short,
              coalesce(bool_or(b.paused), false) as paused
         from wallet.balance_row b
         left join lateral (select sum(d.slice_amount) as owed from wallet.deferred_charge d
                             where b.kind = 'slice' and d.account_id = b.account_id and d.sub_account_id = b.sub_account_id and d.applied_at is null) o on true
        where b.account_id = $1 and b.kind in ('account', 'slice')`,
      [accountId],
    );
    const x = r.rows[0];
    const row = BigInt(x?.row ?? '0');
    const av = BigInt(x?.av ?? '0');
    const res = BigInt(x?.res ?? '0');
    const owed = BigInt(x?.owed ?? '0');
    return { accountRow: row, slicesAvailable: av, reserved: res, owed, short: BigInt(x?.short ?? '0'), total: row + av + res - owed, paused: x?.paused ?? false };
  }

  async row(accountCode: string): Promise<{ available: Millionths; reserved: Millionths } | null> {
    const r = await this.pool.query<{ available: string; reserved: string }>(
      `select b.available::text, b.reserved::text from wallet.balance_row b join wallet.ledger_account a on a.id = b.available_account_id where a.code = $1`,
      [accountCode],
    );
    const x = r.rows[0];
    return x ? { available: BigInt(x.available), reserved: BigInt(x.reserved) } : null;
  }

  static refusalMessage(reason: RefusalReason): string {
    if (reason === 'unpriced') return 'It has no price here now, so nothing was done. It goes once a price for it is in force.';
    return walletRefused(reason);
  }

  static memberOpId(batchOpId: string, n: number): string {
    return `${batchOpId}:${n}`;
  }

  static readonly AI = AI;
}
