// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { UsageRecord } from '@mados/tools';
import type { Pool } from './db.ts';
import { uuidv7 } from './ids.ts';
import { TOKEN_ITEMS } from './prices.ts';
import type { UsageReport } from './types.ts';
import { type Wallet } from './wallet.ts';

export type UsageApplied = 'settled' | 'released' | 'charged' | 'charged_late' | 'deferred' | 'own_key' | 'replay' | 'invalid';

export interface UsageEventRow {
  eventId: string;
  accountId: string;
  subAccountId: string | null;
  data: unknown;
  raisedAt?: Date;
}

async function alert(pool: Pool, kind: string, row: UsageEventRow, detail: Record<string, string>, at: Date): Promise<void> {
  await pool.query(
    `insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at) values ($1, $2, $3, $4, $5, $6)`,
    [uuidv7(at.getTime()), kind, row.accountId, row.subAccountId, JSON.stringify({ event: row.eventId, ...detail }), at],
  );
}

export async function ensureWallet(w: Wallet, accountId: string, subAccountId: string): Promise<void> {
  const open = await w.pool.query<{ kind: string }>(
    `select kind from wallet.balance_row where (kind = 'account' and account_id = $1) or (kind in ('slice', 'sub_wallet') and account_id = $1 and sub_account_id = $2)`,
    [accountId, subAccountId],
  );
  if (!open.rows.some((r) => r.kind === 'account')) await w.openAccount({ accountId });
  if (!open.rows.some((r) => r.kind === 'slice')) await w.openSubAccount({ accountId, subAccountId });
  if (!open.rows.some((r) => r.kind === 'sub_wallet')) await w.ensureRebilledWallet(accountId, subAccountId, { missing: true });
}

const OWN_ACCOUNT_PROVIDER = 'own-account';

function providerOf(w: Wallet, item: string, version: number, ownAccount: boolean): string {
  return ownAccount ? (w.prices.providerIfPriced(item, version) ?? OWN_ACCOUNT_PROVIDER) : w.prices.provider(item, version);
}

export async function applyUsage(w: Wallet, row: UsageEventRow): Promise<UsageApplied> {
  const at = w.cfg.clock();
  const parsed = UsageRecord.safeParse(row.data);
  const sub = row.subAccountId ?? row.accountId;
  const exists = row.subAccountId === null || (await w.pool.query('select 1 from sub_accounts where id = $1', [sub])).rows.length > 0;
  if (!parsed.success || !exists) {
    const why = !parsed.success ? parsed.error.issues.map((i) => `${i.path.join('.')} ${i.message}`).join('; ') : 'not in a Sub-account of its Account';
    await alert(w.pool, 'usage_invalid', row, { why }, at);
    return 'invalid';
  }
  const u = parsed.data;
  await ensureWallet(w, row.accountId, sub);
  const happenedAt = u.happenedAt === undefined ? (row.raisedAt ?? at) : new Date(u.happenedAt);
  const report: UsageReport = {
    subAccountId: sub,
    accountId: row.accountId,
    opId: u.key,
    provider: u.provider ?? providerOf(w, TOKEN_ITEMS[u.item]?.[0] ?? u.item, w.prices.versionAt(happenedAt), u.ownAccount === true),
    providerRef: u.providerRef ?? null,
    direction: u.direction ?? 'outbound',
    item: u.item,
    quantity: BigInt(u.quantity),
    quantityOut: BigInt(u.quantityOut ?? 0),
    happenedAt,
    ...(u.serviceLocation === undefined ? {} : { serviceLocation: u.serviceLocation }),
    ...(u.jurisdiction === undefined ? {} : { jurisdiction: u.jurisdiction }),
  };
  if (u.replaces !== undefined) {
    if (!(await w.creditUsage({ subAccountId: sub, accountId: row.accountId, opId: u.replaces }))) return 'released';
    if (u.quantity === 0 && (u.quantityOut ?? 0) === 0) return 'released';
  }
  if (u.ownAccount === true) return ownAccount(w, report, u.reservationId);
  if (u.reservationId !== undefined) return w.settle({ ...report, reservationId: u.reservationId });
  if (report.direction === 'inbound') return w.charge(report);
  const seen = await w.pool.query('select 1 from wallet.usage_event where sub_account_id = $1 and op_id = $2', [sub, u.key]);
  if (seen.rows.length > 0) return 'replay';
  if (TOKEN_ITEMS[u.item] === undefined && u.quantity > 0) {
    const reserved = await w.reserve({ subAccountId: sub, accountId: row.accountId, opId: u.key, item: u.item, units: BigInt(u.quantity) });
    if (reserved.status !== 'refused') return w.settle({ ...report, reservationId: reserved.reservationId });
  }
  return w.settle({ ...report, reservationId: null });
}

async function ownAccount(w: Wallet, report: UsageReport, reservationId: string | undefined): Promise<UsageApplied> {
  if (reservationId !== undefined) {
    await w.settle({ ...report, opId: `${report.opId}:released`, reservationId, providerRef: null, quantity: 0n, quantityOut: 0n });
  }
  return (await w.recordWithoutLines(report, 'own_key')) ? 'own_key' : 'replay';
}
