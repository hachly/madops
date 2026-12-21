// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ceilDiv, type Millionths } from './money.ts';
import type { RateDetail, Route } from './prices.ts';

export type SupplierRate = {
  item: string;
  cost: Millionths;
  per?: number;
  margin: 'usage' | 'fees';
  unit: string;
  currency: string;
  label: string;
  scope: string;
  route?: Route;
  parts: { amount: Millionths; what: string; source: string; at: string }[];
};

export type SupplierRead = {
  provider: string;
  readAt: Date;
  rates: SupplierRate[];
  complete: string[];
  unpriced: { item: string; why: string }[];
  failed: { scope: string; why: string }[];
};

export type SupplierPricing = {
  marginBps: { usage: number; fees: number };
  freshForMs: number;
  everyMs: number;
};

export type StagedRate = { item: string; per: number; price: Millionths; cost: Millionths; detail: RateDetail };

const ITEM = /^[a-z0-9][a-z0-9.-]{0,63}$/;
const PREFIX = /^\d{1,15}$/;

export function priceAt(cost: Millionths, marginBps: number): Millionths {
  return ceilDiv(cost * BigInt(10_000 + marginBps), 10_000n);
}

export function stage(read: SupplierRead, pricing: SupplierPricing): { rates: StagedRate[] } | { refused: string } {
  const faults: string[] = [];
  const fault = (why: string) => {
    if (faults.length < 20) faults.push(why);
  };
  if (!/^[a-z][a-z0-9-]{0,31}$/.test(read.provider)) fault(`the provider's name ${JSON.stringify(read.provider)} is not one`);
  if (Number.isNaN(read.readAt.getTime())) fault('the read has no time');
  for (const [name, bps] of Object.entries(pricing.marginBps)) if (!Number.isInteger(bps) || bps < 0) fault(`the ${name} margin ${bps} is not a whole number of basis points at or above 0`);
  const seen = new Set<string>();
  const rates: StagedRate[] = [];
  for (const r of read.rates) {
    const at = `${r.item}:`;
    if (!ITEM.test(r.item)) fault(`${at} not an item name`);
    if (seen.has(r.item)) fault(`${at} priced twice`);
    seen.add(r.item);
    if (r.currency !== 'USD') fault(`${at} priced in ${r.currency}, not USD`);
    if (r.cost <= 0n) fault(`${at} costs ${r.cost}, nothing`);
    const per = r.per ?? 1;
    if (!Number.isInteger(per) || per < 1) fault(`${at} per ${per} is not a whole number of units`);
    if (r.scope.trim() === '') fault(`${at} names no scope`);
    if (r.label.trim() === '') fault(`${at} has no words`);
    if (r.parts.length === 0) fault(`${at} names nothing its cost is made of`);
    const sum = r.parts.reduce((t, p) => t + p.amount, 0n);
    if (sum !== r.cost) fault(`${at} its parts add up to ${sum}, not its cost ${r.cost}`);
    for (const p of r.parts) if (p.amount < 0n || p.source.trim() === '' || p.what.trim() === '') fault(`${at} a part of its cost has no source or a negative amount`);
    if (r.route !== undefined) {
      if (r.route.destinationPrefixes.length === 0 || !r.route.destinationPrefixes.every((p) => PREFIX.test(p))) fault(`${at} its route's destination prefixes are not digits`);
      if (r.route.originationPrefixes.length === 0 || !r.route.originationPrefixes.every((p) => p === 'ALL' || PREFIX.test(p))) fault(`${at} its route's caller prefixes are not digits or ALL`);
    }
    const marginBps = pricing.marginBps[r.margin];
    const price = priceAt(r.cost, marginBps);
    rates.push({
      item: r.item,
      per,
      price,
      cost: r.cost,
      detail: {
        unit: r.unit,
        currency: r.currency,
        label: r.label,
        scope: r.scope,
        margin: r.margin,
        marginBps,
        ...(r.route === undefined ? {} : { route: r.route }),
        parts: r.parts.map((p) => ({ amount: p.amount.toString(), what: p.what, source: p.source, at: p.at })),
      },
    });
  }
  if (faults.length > 0) return { refused: faults.join('; ') };
  return { rates };
}

export function samePrice(a: { per: number; price: bigint; cost: bigint; detail: RateDetail }, b: { per: number; price: bigint; cost: bigint; detail: RateDetail | null }): boolean {
  if (b.detail === null || a.per !== b.per || a.price !== b.price || a.cost !== b.cost) return false;
  const shape = (d: RateDetail) => JSON.stringify([d.unit, d.currency, d.label, d.scope, d.margin, d.marginBps, d.route ?? null, d.parts.map((p) => [p.amount, p.what, p.source])]);
  return shape(a.detail) === shape(b.detail);
}

export const IMPORT_VERSIONS_FROM = 1_000_000;

export const MOST_WITHDRAWN_BPS = 5_000;
export const WITHDRAW_GUARD_FROM = 10;
