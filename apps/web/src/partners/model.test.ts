// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  asCsv,
  byCurrency,
  eligibleRevenue,
  previousMonthEnd,
  partnerLinks,
  shareUrl,
  settlementBatches,
  paymentReview,
  earned,
  commissionState,
  trafficTotals,
} from './model.ts';

describe('partner links', () => {
  const settings = { siteUrl: 'https://example.org/' };
  const partner = { accountId: 'agency', code: 'acme', terms: { canRecruit: true } };
  const branded = { ...settings, linkHost: 'go.example.org' };
  it('prefers the default branded slug and falls back to the direct URL without a link host', () => {
    expect(partnerLinks(branded, partner, [])).toEqual({ referral: 'https://go.example.org/r/acme', recruitment: '' });
    expect(partnerLinks({ ...settings, linkHost: '' }, partner, []).referral).toBe('https://example.org/?ref=acme');
  });
  it('uses the first active recruitment campaign belonging to this eligible partner', () => {
    const campaign = { partnerId: 'agency', kind: 'recruit' as const, archived: false, slug: 'team' };
    const skipped = [
      { ...campaign, partnerId: 'another', slug: 'other' },
      { ...campaign, archived: true, slug: 'old' },
      { ...campaign, kind: 'referral' as const, slug: 'new' },
    ];
    expect(partnerLinks(branded, partner, skipped).recruitment).toBe('');
    expect(partnerLinks(branded, partner, [...skipped, campaign, { ...campaign, slug: 'second' }]).recruitment).toBe('https://go.example.org/r/team');
    expect(partnerLinks(branded, { ...partner, terms: { canRecruit: false } }, [campaign]).recruitment).toBe('');
  });
  it('resets attribution while retaining unrelated URL parameters and the destination anchor', () => {
    const campaign = '/pricing?utm_medium=video&ref=old&recruiter=old&sub=test&mp_click=1&mp_recruit=2#annual';
    expect(shareUrl(settings, 'acme', false, campaign, 'webinar')).toBe('https://example.org/pricing?utm_medium=video&ref=acme&sub=webinar#annual');
    expect(shareUrl(settings, 'acme', true, campaign)).toBe('https://example.org/pricing?utm_medium=video&recruiter=acme#annual');
  });
  it('ignores missing codes and unsupported URL schemes', () => {
    expect(shareUrl(settings, '')).toBe('');
    expect(shareUrl(settings, 'a', false, 'data:text/plain,example')).toBe('');
  });
});

describe('partner reporting', () => {
  afterEach(() => {
    vi.useRealTimers();
  });
  it('adds grouped clicks and views separately, including unassigned visits only in the overall counts', () => {
    const { total, byCampaign } = trafficTotals([
      { campaignId: 'spring', kind: 'click', count: 3 },
      { campaignId: 'spring', kind: 'view', count: 7 },
      { campaignId: 'summer', kind: 'view', count: 2 },
      { campaignId: 'spring', kind: 'view', count: 4 },
      { campaignId: null, kind: 'click', count: 1 },
    ]);
    expect(total).toEqual({ click: 4, view: 13 });
    expect([...byCampaign]).toEqual([
      ['spring', { click: 3, view: 11 }],
      ['summer', { click: 0, view: 2 }],
    ]);
    expect(trafficTotals([]).total).toEqual({ click: 0, view: 0 });
  });
  it('keeps currencies separate and includes negative adjustments', () => {
    const entries = [{ amount: 500 }, { amount: 200, currency: 'GBP' }, { amount: -20, currency: 'USD' }];
    expect(
      byCurrency(
        entries,
        (r) => r.currency,
        (r) => r.amount,
        (n, currency) => currency + ' ' + n,
        'USD',
      ),
    ).toBe('USD 480 · GBP 200');
  });
  it('counts an invoice event once across direct and second-tier commissions, including refunds', () => {
    const sale = { customerId: 'A', eventKey: 'invoice-1', invoiceId: '1', occurredAt: '2026-12-01', revenue: 50000000 };
    const second = { ...sale, occurredAt: '2026-12-02' };
    const refund = { ...sale, eventKey: 'refund-1', revenue: -10000000 };
    expect(eligibleRevenue([sale, second, refund, { ...refund }])).toBe(40000000);
  });
  it('defaults the statement cut-off to the last day of the previous UTC month', () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2024-03-01T00:05:00Z'));
    expect(previousMonthEnd()).toBe('2024-02-29');
    vi.setSystemTime(new Date('2025-01-01T00:05:00Z'));
    expect(previousMonthEnd()).toBe('2024-12-31');
  });
  it('quotes exported values and prevents formula evaluation without changing numeric adjustments', () => {
    expect(
      asCsv([
        [' First, "last"', ' =formula'],
        ['@nested', -300],
      ]),
    ).toBe('" First, ""last""","\' =formula"\r\n"\'@nested","-300"');
  });
});

it('blocks the entire partner and currency batch if a single commission is on hold', () => {
  const sale = { partnerId: 'A', currency: 'USD', commission: 2500000 };
  const batches = settlementBatches([{ ...sale, held: true }, sale, { ...sale, partnerId: 'B' }, { ...sale, currency: 'EUR' }]);
  expect([...batches.values()]).toEqual([
    { partnerId: 'A', currency: 'USD', amount: 5000000, held: true },
    { partnerId: 'B', currency: 'USD', amount: 2500000, held: false },
    { partnerId: 'A', currency: 'EUR', amount: 2500000, held: false },
  ]);
});

describe('payment review', () => {
  const sale = { partnerId: 'A', currency: 'USD', commission: 2500000, payoutId: null };
  it('retains unrelated approved balances and accumulates held and rejected amounts by currency', () => {
    const review = paymentReview([
      sale,
      { ...sale, held: true },
      { ...sale, rejected: true, commission: 500000 },
      { ...sale, currency: 'EUR', rejected: true },
      { ...sale, partnerId: 'B', held: true },
    ]);
    expect([...review.values()]).toEqual([
      { partnerId: 'A', currency: 'USD', amount: 2500000, underReview: 2500000, denied: 500000, hasHolds: true, hasRejections: true },
      { partnerId: 'A', currency: 'EUR', amount: 0, underReview: 0, denied: 2500000, hasHolds: false, hasRejections: true },
      { partnerId: 'B', currency: 'USD', amount: 0, underReview: 2500000, denied: 0, hasHolds: true, hasRejections: false },
    ]);
  });
  it('preserves a settled transfer and subtracts an eligible refund of that sale once', () => {
    const settled = { ...sale, payoutId: 'already-paid', held: true, rejected: true };
    const reversal = { ...sale, commission: -350000 };
    const denied = { ...sale, rejected: true, commission: 700000 };
    const deniedRefund = { ...sale, rejected: true, commission: -150000 };
    const ledger = [settled, sale, reversal, denied, deniedRefund];
    expect(ledger.map(commissionState)).toEqual(['settled', 'outstanding', 'outstanding', 'rejected', 'rejected']);
    expect(ledger.filter(earned)).toEqual([settled, sale, reversal]);
    expect(paymentReview(ledger).get('A-USD')).toMatchObject({ amount: 2150000, denied: 550000, underReview: 0 });
  });
});
