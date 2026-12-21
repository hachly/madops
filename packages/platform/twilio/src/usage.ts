// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Pool } from 'pg';
import type { TwilioClient } from './client.ts';
import { priceMicros } from './billing.ts';
import { ecbRates, noRate, usdMicros, type Exchange, type ExchangeRates } from './fx.ts';

export type FeeKind = 'number-month' | 'a2p' | 'failed-messages';

export const FEE_CATEGORIES: Readonly<Record<string, FeeKind>> = {
  'phonenumbers-local': 'number-month',
  'phonenumbers-mobile': 'number-month',
  'phonenumbers-tollfree': 'number-month',
  'phonenumbers-setups': 'number-month',
  'a2p-registration-fees': 'a2p',
  'failed-message-processing-fee': 'failed-messages',
};

export const FEE_ITEMS: Readonly<Record<FeeKind, readonly string[]>> = {
  'number-month': ['number.local.month', 'number.mobile.month', 'number.toll-free.month'],
  a2p: ['a2p'],
  'failed-messages': ['sms.failed'],
};

export function feeKindOf(item: string): FeeKind | null {
  for (const [kind, items] of Object.entries(FEE_ITEMS) as [FeeKind, readonly string[]][]) {
    if (items.some((cover) => item === cover || item.startsWith(`${cover}.`))) return kind;
  }
  return null;
}

export interface UsageRecordJson {
  category?: unknown;
  count?: unknown;
  price?: unknown;
  price_unit?: unknown;
  start_date?: unknown;
  as_of?: unknown;
}

export interface SubaccountFee {
  account: string;
  kind: FeeKind;
  day: string;
  cost: bigint;
  count: number;
}

export function feesOf(account: string, day: string, records: readonly UsageRecordJson[], rates: ExchangeRates | null = null): SubaccountFee[] {
  const end = Date.parse(`${day}T00:00:00Z`) + 86_400_000;
  const fees = new Map<FeeKind, SubaccountFee>();
  for (const r of records) {
    const kind = typeof r.category === 'string' ? FEE_CATEGORIES[r.category] : undefined;
    if (kind === undefined || r.start_date !== day) continue;
    const asOf = typeof r.as_of === 'string' ? Date.parse(r.as_of) : Number.NaN;
    if (!(asOf >= end)) throw new Error(`Twilio's ${String(r.category)} usage of ${day} in ${account} is up to date only as of ${String(r.as_of)}`);
    const unit = typeof r.price_unit === 'string' ? r.price_unit.toUpperCase() : 'USD';
    const price = typeof r.price === 'number' ? r.price.toFixed(6) : typeof r.price === 'string' && r.price !== '' ? r.price : '0';
    const cost = unit === 'USD' ? priceMicros(price) : rates === null ? null : usdMicros(price, unit, rates);
    if (cost === null) throw new Error(`Twilio priced its ${String(r.category)} usage of ${day} in ${unit}, not USD, and ${noRate(unit)}`);
    const count = typeof r.count === 'number' ? r.count : typeof r.count === 'string' ? Number(r.count) || 0 : 0;
    const fee = fees.get(kind) ?? { account, kind, day, cost: 0n, count: 0 };
    fee.cost += cost;
    fee.count += count;
    fees.set(kind, fee);
  }
  return [...fees.values()];
}

export function twilioFeesOn(client: TwilioClient, system: Pool, exchange: Exchange = ecbRates()): (day: string) => Promise<SubaccountFee[]> {
  return async (day) => {
    let dayRates: Promise<ExchangeRates> | null = null;
    const { rows } = await system.query<{ account_sid: string }>(
      `SELECT account_sid FROM twilio.accounts WHERE account_sid <> parent_sid
       UNION SELECT account_sid FROM twilio.numbers
       UNION SELECT account_sid FROM twilio.reviews
       EXCEPT SELECT account_sid FROM twilio.accounts WHERE account_sid = parent_sid
       ORDER BY account_sid`,
    );
    const out: SubaccountFee[] = [];
    for (const { account_sid: account } of rows) {
      if (client.parents.includes(account)) continue;
      const records: UsageRecordJson[] = [];
      let path: string | null = `/2010-04-01/Accounts/${account}/Usage/Records/Daily.json?StartDate=${day}&EndDate=${day}&IncludeSubaccounts=false&PageSize=1000`;
      while (path !== null) {
        const page = (await client.call({ method: 'GET', path })) as { usage_records?: UsageRecordJson[]; next_page_uri?: unknown } | null;
        for (const r of page?.usage_records ?? []) records.push(r);
        const next = page?.next_page_uri;
        path = typeof next === 'string' && next !== '' ? next : null;
      }
      const other = records.find((r) => typeof r.category === 'string' && FEE_CATEGORIES[r.category] !== undefined && r.start_date === day && typeof r.price_unit === 'string' && r.price_unit.toUpperCase() !== 'USD')?.price_unit;
      let rates: ExchangeRates | null = null;
      if (typeof other === 'string') {
        rates = await (dayRates ??= exchange(day)).catch((error: unknown) => {
          throw new Error(`Twilio priced the usage of ${day} in ${account} in ${other.toUpperCase()}, not USD, and ${noRate(other.toUpperCase(), error instanceof Error ? error.message : String(error))}`, { cause: error });
        });
      }
      for (const fee of feesOf(account, day, records, rates)) out.push(fee);
    }
    return out;
  };
}
