// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { phoneCallingCode, phoneCountry } from '@mados/shared/phone';
import type { Pool } from './db.ts';
import { ceilDiv, max, type Millionths } from './money.ts';
import { priceAt } from './supplier.ts';

export type PriceLine = { per?: number; price: Millionths; cost: Millionths; provider: string };

export type Route = { service: string; destinationPrefixes: string[]; originationPrefixes: string[] };

export type RateDetail = {
  unit: string;
  currency: string;
  label: string;
  scope: string;
  margin: 'usage' | 'fees';
  marginBps: number;
  route?: Route;
  parts: { amount: string; what: string; source: string; at: string }[];
};

type Entry = { per: bigint; price: bigint; cost: bigint; provider: string; source: 'book' | 'import'; route: Route | null; scope: string | null };

export type Rate = { item: string; version: number; validFrom: Date; per: bigint; price: Millionths; cost: Millionths; provider: string; freshUntil: Date | null; detail: RateDetail };

type Step = { pos: number; entry: Entry | null };

export type AiCaps = { loops: number; inTokens: number; outTokens: number };

export const AI = 'ai';
export const AI_PRO = 'ai.pro';
export const TOKEN_ITEMS: Readonly<Record<string, readonly [string, string]>> = { [AI]: ['ai.in', 'ai.out'], [AI_PRO]: ['ai.pro.in', 'ai.pro.out'] };

export const REBILL_KINDS = ['texts', 'calls', 'email', 'ai', 'numbers', 'registrations'] as const;
export type RebillKind = (typeof REBILL_KINDS)[number];

export type PlanMargins = { usage: number; ai: number };

export function planPrice(item: string, line: { price: Millionths; cost: Millionths }, margins: PlanMargins | null): Millionths {
  if (margins === null) return line.price;
  const kind = kindOf(item);
  const bps = kind === 'ai' ? margins.ai : kind === 'texts' || kind === 'calls' || kind === 'numbers' ? margins.usage : null;
  return bps === null ? line.price : max(line.price, priceAt(line.cost, bps));
}

export function kindOf(item: string): RebillKind | null {
  if (/^(sms|mms)\./.test(item) || item === 'lookup') return 'texts';
  if (item.startsWith('voice.')) return 'calls';
  if (item === AI || item.startsWith('ai.')) return 'ai';
  if (item.startsWith('email.')) return 'email';
  if (item.startsWith('number.')) return 'numbers';
  if (item.startsWith('a2p.')) return 'registrations';
  return null;
}

export const isPhoneFee = (item: string): boolean => /^(number|a2p)\./.test(item);

export type RebillTerm = { markupBps: number; perUsd?: PerUsd | null } | 'account-price';

export type PerUsd = { n: bigint; d: bigint };

type Snapshot = { steps: Map<string, Step[]>; versions: { version: number; from: number }[]; positions: Map<number, number>; fresh: Map<string, number>; scopes: Map<string, number>; firstImported: Map<string, number> };

const APP_LEG = 'voice.app';

const snapshots = new WeakMap<Pool, { revision: string; snapshot: Snapshot }>();
const REVISION = `select concat_ws('/',
  b.n, b.total, b.latest, b.starts, (select count(*) from wallet.price_withdrawal), f.n, f.confirmed, f.expires) as revision
  from (select count(*) as n, coalesce(sum(price), 0) as total, coalesce(max(version), 0) as latest, coalesce(max(valid_from)::text, '') as starts
          from wallet.price_book) b
 cross join (select count(*) as n, coalesce(max(confirmed_at)::text, '') as confirmed, coalesce(sum(extract(epoch from fresh_until)), 0)::text as expires
               from wallet.price_fresh) f`;

const SHARED_LIST: Readonly<Record<string, string>> = { CA: 'US', JE: 'GB', GG: 'GB', IM: 'GB' };

export class PriceBook {
  private steps = new Map<string, Step[]>();
  private versions: { version: number; from: number }[] = [];
  private positions = new Map<number, number>();
  private fresh = new Map<string, number>();
  private scopes = new Map<string, number>();
  private firstImported = new Map<string, number>();
  private readonly agency = new Map<string, { from: number; price: bigint; currency: string }[]>();
  private readonly boughtFromUs: (provider: string) => boolean;

  constructor(boughtFromUs: (provider: string) => boolean = () => true) {
    this.boughtFromUs = boughtFromUs;
  }

  private static async build(pool: Pool): Promise<Snapshot> {
    const r = await pool.query<{ version: number; item: string; per_units: number; price: string; cost: string; provider: string; valid_from: Date; source: 'book' | 'import' | 'withdrawn'; route: Route | null; scope: string | null }>(
      `select version, item, per_units, price::text, cost::text, provider, valid_from, source, detail->'route' as route, detail->>'scope' as scope from wallet.price_book
       union all
       select version, item, 1, '0', '0', provider, valid_from, 'withdrawn', null, null from wallet.price_withdrawal`,
    );
    const vs = new Map<number, number>();
    for (const x of r.rows) vs.set(x.version, x.valid_from.getTime());
    const versions = [...vs].map(([version, from]) => ({ version, from })).sort((a, b) => a.from - b.from || a.version - b.version);
    const positions = new Map<number, number>();
    versions.forEach((v, i) => positions.set(v.version, i));
    const rows = r.rows.map((x) => ({ x, pos: positions.get(x.version) ?? 0 })).sort((a, b) => a.pos - b.pos);
    const imported = new Set<string>();
    const steps = new Map<string, Step[]>();
    const scopes = new Map<string, number>();
    const firstImported = new Map<string, number>();
    for (const { x, pos } of rows) {
      if (x.source === 'import' && x.scope !== null && !scopes.has(x.scope)) scopes.set(x.scope, pos);
      if (x.source === 'import' && !firstImported.has(x.item)) firstImported.set(x.item, pos);
      if (x.source === 'book' && imported.has(x.item)) continue;
      if (x.source !== 'book') imported.add(x.item);
      const entry: Entry | null =
        x.source === 'withdrawn' ? null : { per: BigInt(x.per_units), price: BigInt(x.price), cost: BigInt(x.cost), provider: x.provider, source: x.source, route: x.source === 'import' ? x.route : null, scope: x.source === 'import' ? x.scope : null };
      const list = steps.get(x.item) ?? [];
      list.push({ pos, entry });
      steps.set(x.item, list);
    }
    const fr = await pool.query<{ item: string; fresh_until: Date }>(`select item, fresh_until from wallet.price_fresh`);
    const fresh = new Map<string, number>();
    for (const x of fr.rows) fresh.set(x.item, x.fresh_until.getTime());
    return { steps, versions, positions, fresh, scopes, firstImported };
  }

  async load(pool: Pool): Promise<void> {
    const revision = (await pool.query<{ revision: string }>(REVISION)).rows[0]?.revision ?? '';
    const kept = snapshots.get(pool);
    let snapshot: Snapshot;
    if (kept !== undefined && kept.revision === revision) snapshot = kept.snapshot;
    else {
      snapshot = await PriceBook.build(pool);
      snapshots.set(pool, { revision, snapshot });
    }
    this.steps = snapshot.steps;
    this.versions = snapshot.versions;
    this.positions = snapshot.positions;
    this.fresh = snapshot.fresh;
    this.scopes = snapshot.scopes;
    this.firstImported = snapshot.firstImported;
    const ag = await pool.query<{ account_id: string; item: string; valid_from: Date; currency: string; price: string }>(
      `select account_id, item, valid_from, currency, price::text from wallet.agency_price order by valid_from`,
    );
    this.agency.clear();
    for (const x of ag.rows) {
      const key = `${x.account_id}:${x.item}`;
      const list = this.agency.get(key) ?? [];
      list.push({ from: x.valid_from.getTime(), price: BigInt(x.price), currency: x.currency });
      this.agency.set(key, list);
    }
  }

  versionAt(t: Date): number {
    let v: number | undefined;
    for (const x of this.versions) if (x.from <= t.getTime()) v = x.version;
    if (v === undefined) throw new Error(`no price book in force at ${t.toISOString()}`);
    return v;
  }

  private found(item: string, version: number): Entry | null {
    const pos = this.positions.get(version);
    if (pos === undefined) return null;
    let e: Entry | null = null;
    for (const step of this.steps.get(item) ?? []) {
      if (step.pos > pos) break;
      e = step.entry;
    }
    return e;
  }

  private entry(item: string, version: number): Entry {
    const e = this.found(item, version);
    if (!e) throw new Error(`no price for ${item} in price book version ${version}`);
    return e;
  }

  items(version: number): string[] {
    return [...this.steps.keys()].filter((item) => this.found(item, version) !== null);
  }

  prices(item: string, version: number): boolean {
    return this.found(item, version) !== null;
  }

  inForce(item: string, at: Date): boolean {
    let version: number;
    try {
      version = this.versionAt(at);
    } catch {
      return false;
    }
    const e = this.found(item, version);
    if (e === null) return false;
    if (e.source === 'book') return true;
    const until = this.fresh.get(item);
    return until !== undefined && at.getTime() < until;
  }

  routeItem(service: string, to: string, from: string | null, at: Date): string | null {
    const dest = to.replace(/\D/g, '');
    const orig = from === null ? '' : from.replace(/\D/g, '');
    if (dest === '') return null;
    const shared = dest.startsWith('1') && !['US', 'CA'].includes(phoneCountry(`+${dest}`) ?? 'US') ? 1 : 0;
    const destCountry = phoneCountry(`+${dest}`);
    const codeLength = phoneCallingCode(`+${dest}`)?.length ?? 0;
    const home = (c: string): string => SHARED_LIST[c] ?? c;
    const otherCountry = (scope: string | null): boolean => {
      const c = scope?.startsWith('voice:') === true ? scope.slice('voice:'.length) : null;
      return c !== null && destCountry !== null && home(c) !== home(destCountry);
    };
    let version: number;
    try {
      version = this.versionAt(at);
    } catch {
      return null;
    }
    const longestOf = (prefixes: readonly string[], digits: string): number => prefixes.reduce((n, p) => (digits !== '' && digits.startsWith(p) && p.length > n ? p.length : n), -1);
    const found: { item: string; destLen: number; origLen: number; price: bigint }[] = [];
    for (const [item, steps] of this.steps) {
      if (!steps.some((s) => s.entry?.route?.service === service)) continue;
      const e = this.found(item, version);
      if (e === null || e.route === null || e.route.service !== service || !this.inForce(item, at)) continue;
      const destLen = longestOf(e.route.destinationPrefixes, dest);
      if (destLen < 0 || destLen <= shared || (destLen <= codeLength && otherCountry(e.scope))) continue;
      const origLen = e.route.originationPrefixes.some((p) => p.toUpperCase() === 'ALL') ? 0 : longestOf(e.route.originationPrefixes, orig);
      found.push({ item, destLen, origLen, price: ceilDiv(e.price, e.per) });
    }
    const longest = found.reduce((n, f) => Math.max(n, f.destLen), -1);
    let best: { item: string; origLen: number; price: bigint } | null = null;
    for (const f of found) {
      if (f.destLen !== longest || f.origLen < 0) continue;
      if (best === null || f.origLen > best.origLen || (f.origLen === best.origLen && (f.price > best.price || (f.price === best.price && f.item < best.item)))) best = f;
    }
    return best?.item ?? null;
  }

  importsAny(prefix: string, at: Date): boolean {
    let version: number;
    try {
      version = this.versionAt(at);
    } catch {
      return false;
    }
    for (const item of this.steps.keys()) if (item.startsWith(prefix) && this.found(item, version)?.source === 'import' && this.inForce(item, at)) return true;
    return false;
  }

  importedScope(scope: string, at: Date): boolean {
    let pos: number | undefined;
    try {
      pos = this.positions.get(this.versionAt(at));
    } catch {
      return false;
    }
    if (pos === undefined) return false;
    const kind = scope.endsWith(':*') ? scope.slice(0, -1) : null;
    for (const [s, from] of this.scopes) if (from <= pos && (kind === null ? s === scope : s.startsWith(kind))) return true;
    return false;
  }

  legApart(item: string, at: Date): boolean {
    let pos: number | undefined;
    try {
      pos = this.positions.get(this.versionAt(at));
    } catch {
      return true;
    }
    if (pos === undefined) return true;
    let step: Step | undefined;
    for (const s of this.steps.get(item) ?? []) {
      if (s.pos > pos) break;
      step = s;
    }
    if (step === undefined || step.entry === null || step.entry.source === 'book') return true;
    const apart = this.firstImported.get(APP_LEG);
    return apart !== undefined && step.pos >= apart;
  }

  line(item: string, version: number): { per: bigint; price: Millionths } {
    const e = this.entry(item, version);
    return { per: e.per, price: e.price };
  }

  hasAgencyPrice(accountId: string, item: string): boolean {
    return (this.agency.get(`${accountId}:${this.agencyItem(accountId, item)}`)?.length ?? 0) > 0;
  }

  agencyItem(accountId: string, item: string): string {
    if ((this.agency.get(`${accountId}:${item}`)?.length ?? 0) > 0) return item;
    const number = /^(number\.(?:local|mobile|national|toll-free)\.month)\.[a-z]{2}$/.exec(item);
    if (number?.[1] !== undefined) return number[1];
    const base = /^(sms\.out|sms\.in|mms\.out|mms\.in|voice\.out|voice\.in)\./.exec(item);
    return base?.[1] ?? item;
  }

  provider(item: string, version: number): string {
    return this.entry(item, version).provider;
  }

  providerIfPriced(item: string, version: number): string | null {
    return this.found(item, version)?.provider ?? null;
  }

  imported(item: string, version: number): boolean {
    return this.found(item, version)?.source === 'import';
  }

  ours(item: string, units: bigint, version: number, margins: PlanMargins | null): Millionths {
    const e = this.entry(item, version);
    if (!this.boughtFromUs(e.provider)) return 0n;
    return ceilDiv(units * planPrice(item, e, margins), e.per);
  }

  cost(item: string, units: bigint, version: number): Millionths {
    const e = this.entry(item, version);
    return ceilDiv(units * e.cost, e.per);
  }

  theirPrice(accountId: string, term: RebillTerm, item: string, units: bigint, version: number, t: Date, margins: PlanMargins | null): Millionths | null {
    if (term !== 'account-price') {
      const e = this.entry(item, version);
      if (term.perUsd === null) return null;
      const ours = planPrice(item, e, margins);
      const unit = term.perUsd === undefined ? ours : ceilDiv(ours * term.perUsd.n, term.perUsd.d);
      return ceilDiv(units * ceilDiv(unit * BigInt(term.markupBps), 10_000n), e.per);
    }
    return this.hasAgencyPrice(accountId, item) ? this.agencyPrice(accountId, item, units, version, t) : null;
  }

  agencyPrice(accountId: string, item: string, units: bigint, version: number, t: Date): Millionths {
    const list = this.agency.get(`${accountId}:${this.agencyItem(accountId, item)}`);
    let p: bigint | undefined;
    for (const x of list ?? []) if (x.from <= t.getTime()) p = x.price;
    if (p === undefined) throw new Error(`Account ${accountId} has no price for ${item} at ${t.toISOString()}`);
    return ceilDiv(units * p, this.entry(item, version).per);
  }

  estimate(
    o: { accountId: string; item: string; units: bigint; version: number; at: Date; rebill: RebillTerm | null; margins: PlanMargins | null },
    ai: AiCaps,
  ): { slice: Millionths; sub: Millionths } {
    const theirs = (item: string, units: bigint) => (o.rebill === null ? 0n : (this.theirPrice(o.accountId, o.rebill, item, units, o.version, o.at, o.margins) ?? 0n));
    const tokens = TOKEN_ITEMS[o.item];
    if (tokens) {
      const [input, output] = tokens;
      const calls = o.units * BigInt(ai.loops);
      const inT = BigInt(ai.inTokens);
      const outT = BigInt(ai.outTokens);
      const slice = calls * (this.ours(input, inT, o.version, o.margins) + this.ours(output, outT, o.version, o.margins));
      return { slice, sub: calls * (theirs(input, inT) + theirs(output, outT)) };
    }
    return { slice: this.ours(o.item, o.units, o.version, o.margins), sub: theirs(o.item, o.units) };
  }
}

export function billedItems(item: string, quantity: bigint, quantityOut: bigint): { item: string; units: bigint }[] {
  const tokens = TOKEN_ITEMS[item];
  if (tokens) {
    return [
      { item: tokens[0], units: quantity },
      { item: tokens[1], units: quantityOut },
    ].filter((x) => x.units > 0n);
  }
  return quantity > 0n ? [{ item, units: quantity }] : [];
}
