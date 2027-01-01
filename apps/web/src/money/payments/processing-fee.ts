// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { chargeStep } from '@mados/shared/money';
import type { Money } from '../common.tsx';

export interface FeeTerms {
  basisPoints: number;
  flat: Money | null;
  methods: readonly string[];
}

export const FEE_BPS_MAX = 1000;
export const FEE_CAP_BPS = 1000;

export const FEE_METHODS = ['card', 'apple-pay', 'google-pay', 'bank-debit', 'pay-later'] as const;
export type FeeMethod = (typeof FEE_METHODS)[number];

export function halfUpShare(amountMicros: number, numerator: number, denominator: number, currency: string): number {
  if (amountMicros <= 0 || numerator <= 0 || denominator <= 0) return 0;
  const unit = BigInt(chargeStep(currency));
  const scaled = BigInt(denominator) * unit;
  const units = (BigInt(amountMicros) * BigInt(numerator) * 2n + scaled) / (scaled * 2n);
  return Number(units * unit);
}

export function feeFor(terms: FeeTerms | null | undefined, baseMicros: number, currency: string, method: string): Money | null {
  if (!terms || baseMicros <= 0 || !terms.methods.includes(method)) return null;
  const flat = terms.flat !== null && terms.flat.currency === currency ? terms.flat.amountMicros : 0;
  const worked = BigInt(halfUpShare(baseMicros, terms.basisPoints, 10_000, currency)) + BigInt(flat);
  const cap = BigInt(halfUpShare(baseMicros, FEE_CAP_BPS, 10_000, currency));
  const amountMicros = Number(worked < cap ? worked : cap);
  return amountMicros > 0 ? { amountMicros, currency } : null;
}

export interface FeeHeld {
  amount: Money;
  tip: Money;
  fee: Money;
  refunded: Money;
  feeRefunded: Money;
  refundable: Money;
}

function refundFeeShare(p: FeeHeld, partMicros: number): number {
  const fee = p.fee.amountMicros;
  if (fee <= 0 || partMicros <= 0) return 0;
  const left = Math.max(0, fee - p.feeRefunded.amountMicros);
  const base = Math.max(0, p.amount.amountMicros - p.tip.amountMicros - fee);
  const besides = Math.max(0, p.refunded.amountMicros - p.feeRefunded.amountMicros);
  const before = Math.min(besides, base);
  const after = Math.min(besides + partMicros, base);
  if (after >= base) return left;
  return Math.min(left, halfUpShare(fee, after - before, base, p.amount.currency));
}

export interface RefundBack {
  part: number;
  fee: number;
  back: number;
}

export const refundOfPart = (p: FeeHeld, partMicros: number): RefundBack => {
  const fee = refundFeeShare(p, partMicros);
  return { part: partMicros, fee, back: Number(BigInt(partMicros) + BigInt(fee)) };
};

export const mostBack = (p: FeeHeld): RefundBack => refundOfPart(p, p.refundable.amountMicros);

export function refundGiving(p: FeeHeld, backMicros: number): RefundBack {
  const most = mostBack(p);
  if (backMicros >= most.back) return most;
  const unit = chargeStep(p.refundable.currency);
  let low = 0;
  let high = Math.floor(p.refundable.amountMicros / unit);
  while (low < high) {
    const mid = Math.ceil((low + high) / 2);
    if (refundOfPart(p, mid * unit).back <= backMicros) low = mid;
    else high = mid - 1;
  }
  return refundOfPart(p, low * unit);
}

export function bpsOfPercent(text: string): number | null {
  const typed = text.trim();
  if (typed === '') return 0;
  const parts = /^(\d{1,3})(?:[.,](\d{0,2}))?$/.exec(typed);
  if (!parts) return null;
  const bps = Number(parts[1]) * 100 + Number((parts[2] ?? '').padEnd(2, '0'));
  return bps <= FEE_BPS_MAX ? bps : null;
}

export function percentOfBps(bps: number): string {
  if (bps <= 0) return '';
  const whole = Math.floor(bps / 100);
  const fraction = String(bps % 100).padStart(2, '0').replace(/0+$/, '');
  return fraction === '' ? String(whole) : `${whole}.${fraction}`;
}
