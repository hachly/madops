// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Pool } from 'pg';
import type { TwilioClient } from './client.ts';
import { ecbRates, noRate, usdMicros, type Exchange, type ExchangeRates } from './fx.ts';

export function priceMicros(price: string): bigint {
  const match = /^-?(\d+)(?:\.(\d+))?$/.exec(price.trim());
  if (!match) throw new Error(`Twilio gave a price we cannot read: ${price}`);
  const fraction = (match[2] ?? '').padEnd(6, '0');
  const micros = BigInt(match[1] ?? '0') * 1_000_000n + BigInt(fraction.slice(0, 6));
  const rounded = /[1-9]/.test(fraction.slice(6)) ? micros + 1n : micros;
  return match[0].startsWith('-') ? -rounded : rounded;
}

interface Priced {
  sid?: unknown;
  price?: unknown;
  price_unit?: unknown;
  status?: unknown;
  parent_call_sid?: unknown;
}

export type BilledRecord = { ref: string; cost: bigint; parent: string | null; account: string };

const UNCHARGED = new Set(['failed', 'canceled', 'busy', 'no-answer']);

export function twilioBilledOn(client: TwilioClient, system: Pool, exchange: Exchange = ecbRates()): (day: string) => Promise<BilledRecord[]> {
  async function pages<T>(first: string, key: string): Promise<T[]> {
    const out: T[] = [];
    let path: string | null = first;
    while (path !== null) {
      const page = (await client.call({ method: 'GET', path })) as Record<string, unknown> | null;
      const listed = page?.[key];
      if (Array.isArray(listed)) for (const item of listed as T[]) out.push(item);
      const next = page?.['next_page_uri'];
      path = typeof next === 'string' && next !== '' ? next : null;
    }
    return out;
  }

  return async (day) => {
    const { rows } = await system.query<{ account_sid: string }>(
      `SELECT account_sid FROM (
         SELECT account_sid FROM twilio.accounts WHERE parent_sid <> account_sid
         UNION SELECT account_sid FROM twilio.numbers
         UNION SELECT account_sid FROM twilio.sends WHERE created_at >= $1::date AND created_at < $1::date + 1
         UNION SELECT account_sid FROM twilio.calls WHERE created_at >= $1::date AND created_at < $1::date + 1) ours
       WHERE account_sid NOT IN (SELECT account_sid FROM twilio.accounts WHERE parent_sid = account_sid)`,
      [day],
    );
    const accounts = new Set<string>([...client.parents, ...rows.map((r) => r.account_sid)]);
    const records: BilledRecord[] = [];
    let dayRates: Promise<ExchangeRates> | null = null;
    const take = async (item: Priced, what: string, account: string) => {
      const sid = item.sid;
      if (typeof sid !== 'string') return;
      if (typeof item.price !== 'string' || item.price === '') {
        if (typeof item.status === 'string' && UNCHARGED.has(item.status)) return;
        throw new Error(`Twilio has not priced ${what} ${sid} of ${day} yet`);
      }
      const unit = typeof item.price_unit === 'string' ? item.price_unit.toUpperCase() : 'USD';
      let cost: bigint | null;
      if (unit === 'USD') cost = priceMicros(item.price);
      else {
        const refused = (why?: string, cause?: unknown) => new Error(`Twilio priced ${what} ${sid} in ${unit}, not USD, and ${noRate(unit, why)}`, { cause });
        const rates = await (dayRates ??= exchange(day)).catch((error: unknown) => {
          throw refused(error instanceof Error ? error.message : String(error), error);
        });
        cost = usdMicros(item.price, unit, rates);
        if (cost === null) throw refused();
      }
      // Twilio reports Message and Call debits as negative prices.
      records.push({ ref: sid, cost: cost < 0n ? -cost : cost, parent: typeof item.parent_call_sid === 'string' && item.parent_call_sid !== '' ? item.parent_call_sid : null, account });
    };
    for (const account of accounts) {
      for (const m of await pages<Priced>(`/2010-04-01/Accounts/${account}/Messages.json?DateSent=${day}&PageSize=1000`, 'messages')) await take(m, 'message', account);
      for (const c of await pages<Priced>(`/2010-04-01/Accounts/${account}/Calls.json?StartTime=${day}&PageSize=1000`, 'calls')) await take(c, 'call', account);
    }
    return records;
  };
}
