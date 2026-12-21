// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Pool, Row, Tx } from './db.ts';
import { uuidv7 } from './ids.ts';
import type { Millionths } from './money.ts';

export const USD = 'USD';
export const PROMO = 'PROMO';
export const agencyLedger = (accountId: string, currency: string): string => `${accountId}-${currency}`;

export const code = {
  wallet: (a: string) => `${a}:wallet`,
  slice: (a: string, s: string) => `${a}/${s}:slice`,
  held: (a: string, s: string) => `${a}/${s}:held`,
  cw: (a: string, s: string) => `${a}/${s}:cw`,
  cwHeld: (a: string, s: string) => `${a}/${s}:cw-held`,
  usage: (item: string) => `ours:usage:${item}`,
  cost: (provider: string) => `ours:cost:${provider}`,
  owed: (provider: string) => `owed:${provider}`,
  promoExpense: 'ours:promo-expense',
  refundsDue: 'ours:refunds-due',
  disputeFees: 'ours:dispute-fees',
  unattributed: 'ours:unattributed',
  stripeOurs: 'stripe:ours',
  agencyPayments: (a: string) => `stripe:${a}`,
  refundedOutside: (a: string) => `${a}:refunded-outside`,
  rebill: (a: string, item: string) => `${a}:rebill:${item}`,
  promoIssued: 'promo:issued',
  promo: (a: string) => `${a}:promo`,
  promoUsed: 'promo:used',
  fixture: (ledger: string) => (ledger === USD ? 'fixture:opening' : `fixture:opening:${ledger}`),
} as const;

export type AccountSpec = {
  code: string;
  ledger: string;
  type: string;
  accountId?: string | null;
  subAccountId?: string | null;
  liabilityHolder: string;
};

type Queryable = Pick<Pool, 'query'> | Tx;
async function rows<T extends Row>(q: Queryable, text: string, values: unknown[]): Promise<T[]> {
  if ('q' in q) return q.q<T>(text, values);
  return (await q.query<T>(text, values)).rows;
}

type LedgerAccount = { id: string; ledger: string };

export class Accounts {
  private readonly committed = new WeakMap<Pick<Pool, 'query'>, Map<string, LedgerAccount>>();

  // Savepoint releases and transaction reads can still roll back.
  private cache(q: Queryable): Map<string, LedgerAccount> | undefined {
    const pool = 'q' in q ? q.pool : q;
    if (!pool || 'walletSavepoints' in pool) return undefined;
    let byCode = this.committed.get(pool);
    if (!byCode) {
      byCode = new Map();
      this.committed.set(pool, byCode);
    }
    return byCode;
  }

  async ensure(q: Queryable, a: AccountSpec): Promise<string> {
    const hit = this.cache(q)?.get(a.code);
    if (hit) return hit.id;
    const row = (await this.ensureMany(q, [a])).get(a.code);
    if (!row) throw new Error(`no ledger account ${a.code}`);
    return row.id;
  }

  async ensureMany(q: Queryable, specs: readonly AccountSpec[], required: readonly string[] = []): Promise<ReadonlyMap<string, LedgerAccount>> {
    const cached = this.cache(q);
    const selected = new Map<string, LedgerAccount>();
    const missing = new Map<string, AccountSpec>();
    for (const a of specs) if (!cached?.has(a.code) && !missing.has(a.code)) missing.set(a.code, a);
    const accounts = [...missing.values()];
    const codes: string[] = [];
    for (const code of new Set([...specs.map((a) => a.code), ...required])) {
      const hit = cached?.get(code);
      if (hit) selected.set(code, hit);
      else codes.push(code);
    }
    if (codes.length === 0) return selected;
    if (accounts.length > 0) {
      await rows(
        q,
        `insert into wallet.ledger_account (id, code, ledger, type, account_id, sub_account_id, liability_holder)
       select * from unnest($1::uuid[], $2::text[], $3::text[], $4::text[], $5::uuid[], $6::uuid[], $7::text[])
       order by 2 on conflict (code) do nothing`,
        [
          accounts.map(() => uuidv7()),
          accounts.map((a) => a.code),
          accounts.map((a) => a.ledger),
          accounts.map((a) => a.type),
          accounts.map((a) => a.accountId ?? null),
          accounts.map((a) => a.subAccountId ?? null),
          accounts.map((a) => a.liabilityHolder),
        ],
      );
    }
    const found = await rows<{ id: string; code: string; ledger: string }>(q, `select id, code, ledger from wallet.ledger_account where code = any($1::text[])`, [codes]);
    if (found.length !== codes.length) throw new Error('Could not load all ledger accounts');
    for (const { id, code, ledger } of found) {
      const row = { id, ledger };
      selected.set(code, row);
      if (!('q' in q)) cached?.set(code, row);
    }
    return selected;
  }

  async id(q: Queryable, c: string): Promise<string> {
    return (await this.get(q, c)).id;
  }

  async get(q: Queryable, c: string): Promise<LedgerAccount> {
    const cached = this.cache(q);
    const hit = cached?.get(c);
    if (hit) return hit;
    const r = await rows<LedgerAccount>(q, `select id, ledger from wallet.ledger_account where code = $1`, [c]);
    const first = r[0];
    if (!first) throw new Error(`no ledger account ${c}`);
    if (!('q' in q)) cached?.set(c, first);
    return first;
  }
}

export type Posting = {
  opKey: string;
  ledger: string;
  kind: string;
  item?: string | null;
  accountId?: string | null;
  subAccountId?: string | null;
  debit: string;
  credit: string;
  amount: Millionths;
  hour?: string | null;
  paymentAccount?: string | null;
  paymentRef?: string | null;
  liabilityHolder?: string | null;
  principalKind?: string | null;
  principalId?: string | null;
  reason?: string | null;
};

export async function post(tx: Tx, accounts: Accounts, p: Posting, now: string): Promise<{ fresh: boolean }> {
  if (p.amount <= 0n) throw new Error(`a posting must be positive: ${p.opKey} ${p.amount}`);
  const d = await accounts.get(tx, p.debit);
  const c = await accounts.get(tx, p.credit);
  if (d.ledger !== p.ledger || c.ledger !== p.ledger) {
    throw new Error(`posting ${p.opKey} crosses ledgers: ${p.debit} (${d.ledger}) -> ${p.credit} (${c.ledger}) in ${p.ledger}`);
  }
  const r = await tx.q(
    `insert into wallet.transfer (id, op_key, ledger, kind, item, account_id, sub_account_id, debit_account_id, credit_account_id, amount,
       hour, payment_account, payment_ref, liability_holder, principal_kind, principal_id, reason, created_at)
     values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)
     on conflict (op_key) do nothing returning id`,
    [
      uuidv7(), p.opKey, p.ledger, p.kind, p.item ?? null, p.accountId ?? null, p.subAccountId ?? null, d.id, c.id, p.amount.toString(),
      p.hour ?? null, p.paymentAccount ?? null, p.paymentRef ?? null, p.liabilityHolder ?? null, p.principalKind ?? null,
      p.principalId ?? null, p.reason ?? null, now,
    ],
  );
  return { fresh: r.length > 0 };
}

export type Balance = { ledger: string; type: string; balance: Millionths };

export async function postedBalances(q: Queryable): Promise<Map<string, Balance>> {
  const r = await rows<{ code: string; ledger: string; type: string; balance: string }>(
    q,
    `select a.code, a.ledger, a.type,
            (coalesce((select sum(t.amount) from wallet.transfer t where t.credit_account_id = a.id), 0)
           - coalesce((select sum(t.amount) from wallet.transfer t where t.debit_account_id = a.id), 0))::text as balance
       from wallet.ledger_account a`,
    [],
  );
  return new Map(r.map((x) => [x.code, { ledger: x.ledger, type: x.type, balance: BigInt(x.balance) }]));
}

export async function unpostedEffects(q: Queryable): Promise<Map<string, Millionths>> {
  const r = await rows<{ code: string; eff: string }>(
    q,
    `with u as (
       select l.* from wallet.line l
         join wallet.balance_row b on b.kind = 'slice' and b.sub_account_id = l.sub_account_id
        where l.seq > b.posted_through)
     select a.code, sum(case when u.credit_account_id = a.id then u.amount else -u.amount end)::text as eff
       from u join wallet.ledger_account a on a.id in (u.debit_account_id, u.credit_account_id)
      group by a.code`,
    [],
  );
  return new Map(r.map((x) => [x.code, BigInt(x.eff)]));
}
