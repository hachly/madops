// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export interface Settings {
  mode: 'disabled' | 'cloud' | 'both' | 'local';
  siteUrl: string;
  signupUrl: string;
  linkHost: string;
  cloudUrl: string;
  windowDays: number;
  currency: string;
  rates: Record<string, number>;
  maxBps: number;
  legalParty?: string;
  legalLaw?: string;
}

export interface Terms {
  directBps: number;
  secondBps: number;
  duration: 'lifetime' | 'first' | 'months';
  months: number;
  buyoutMultiple: number;
  waiverBps: number;
  canRecruit: boolean;
  noticeDays: number;
  planName: string;
}

export interface Partner {
  accountId: string;
  name: string;
  code: string;
  status: string;
  terms: Terms;
  recruiterId: string | null;
  terminatedAt: string | null;
  createdAt: string;
  payoutDetails?: string;
}

export interface Plan {
  id: string;
  name: string;
  terms: Terms;
  founding: boolean;
}

interface Saved {
  id: string;
  partnerId: string;
  createdAt: string;
}

export interface Agreement extends Saved {
  body: string;
  signature: string;
  ownerSignature: string | null;
  signedAt: string | null;
  terms: Terms;
  pdf?: string;
  supersededAt?: string;
  digest?: string;
  status?: string;
}

export interface Campaign extends Saved {
  slug: string;
  name: string;
  destination: string;
  kind: 'referral' | 'recruit';
  archived: boolean;
  channel: string;
}

export interface Referral {
  customerId: string;
  name: string | null;
  email: string | null;
  partnerId: string;
  recruiterId: string | null;
  recruitedBy: string | null;
  planId: string | null;
  status: string;
  signedUpAt: string;
  firstPaidAt: string | null;
  renewsAt?: string | null;
  cancelAt?: string | null;
  currency?: string;
  campaignId: string | null;
  risk: string | null;
  source: string;
  mrr: number;
  mrrCommission: number;
  rateBps: number;
  tier: 1 | 2;
}

export interface Entry {
  id: string;
  partnerId: string;
  customerId: string;
  invoiceId: string;
  sourceCurrency?: string;
  fxRate?: number;
  sourceRevenue?: number | null;
  eventKey?: string;
  held?: boolean;
  rejected?: boolean;
  tier: 1 | 2;
  currency: string;
  revenue: number;
  commission: number;
  occurredAt: string;
  months: number;
  payoutId: string | null;
}

interface Visit {
  day: string;
  campaignId: string | null;
  partnerId: string;
  kind: 'click' | 'view';
  source: string;
  country: string;
  device: string;
  count: number;
  uniqueVisitors: number;
}

export interface Claim extends Saved {
  status: string;
  name: string;
  details: string;
  introducedAt: string;
  reason?: string;
}
export interface Preferences {
  email: boolean;
  inApp: boolean;
  digest: 'off' | 'weekly' | 'monthly';
  events: string[];
}
export interface Data {
  settings: Settings;
  partners: Partner[];
  plans: Plan[];
  campaigns: Campaign[];
  referrals: Referral[];
  ledger: Entry[];
  agreements: Agreement[];
  payouts: (Saved & { through: string; amount: number; reference: string; currency: string; status?: string })[];
  resources: (Saved & { category: string; title: string; body: string; url?: string; planId?: string })[];
  claims: Claim[];
  discounts: (Saved & {
    code: string;
    bps: number;
    amount: number;
    currency: string;
    endsAt?: string;
    months: number;
    maxUses: number;
    uses?: number;
    planId?: string;
  })[];
  waivers: (Saved & { accountId: string; bps: number; endsAt?: string; partnerOnly: boolean; reason: string })[];
  team: { userId: string; permissions: string[] }[];
  preferences: Preferences;
  notifications: { id: string; kind: string; createdAt: string; message: string }[];
  permissions: string[];
  visits: Visit[];
  buyouts: (Saved & { reference: string; amount: number; currency: string })[];
}

export const pct = (bps: number) => (bps / 100).toString() + '%';
export const today = () => new Date().toISOString().slice(0, 10);
export function previousMonthEnd() {
  const now = new Date();
  return new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), 0)).toISOString().slice(0, 10);
}

export function shareUrl(settings: Pick<Settings, 'siteUrl'>, code: string, recruit = false, destination?: string, slug?: string) {
  try {
    const url = new URL(destination || settings.siteUrl, settings.siteUrl);
    if (!['http:', 'https:'].includes(url.protocol) || !code) return '';
    for (const key of ['ref', 'recruiter', 'sub', 'mp_click', 'mp_recruit']) url.searchParams.delete(key);
    url.searchParams.set(recruit ? 'recruiter' : 'ref', code);
    if (slug) url.searchParams.set('sub', slug);
    return url.href;
  } catch {
    return '';
  }
}

export function byCurrency<T>(
  items: T[],
  unit: (row: T) => string | undefined,
  amount: (row: T) => number,
  format: (n: number, currency: string) => string,
  defaultCurrency: string,
): string {
  const totals = new Map<string, number>();
  for (const item of items) {
    const code = unit(item) || defaultCurrency;
    totals.set(code, (totals.get(code) ?? 0) + (amount(item) || 0));
  }
  return totals.size ? [...totals].map(([code, n]) => format(n, code)).join(' · ') : format(0, defaultCurrency);
}

export function trafficTotals(visits: Pick<Visit, 'campaignId' | 'kind' | 'count'>[]) {
  const total = { click: 0, view: 0 };
  const byCampaign = new Map<string, typeof total>();
  for (const { campaignId, kind, count } of visits) {
    total[kind] += count;
    if (!campaignId) continue;
    const campaign = byCampaign.get(campaignId) ?? { click: 0, view: 0 };
    campaign[kind] += count;
    byCampaign.set(campaignId, campaign);
  }
  return { total, byCampaign };
}

export function eligibleRevenue(entries: Pick<Entry, 'customerId' | 'eventKey' | 'invoiceId' | 'occurredAt' | 'revenue'>[]) {
  const seen = new Set<string>();
  return entries.reduce((sum, entry) => {
    const key = entry.eventKey ? [entry.customerId, entry.eventKey].join('/') : [entry.customerId, entry.invoiceId, entry.occurredAt, entry.revenue].join('/');
    if (seen.has(key)) return sum;
    seen.add(key);
    return sum + entry.revenue;
  }, 0);
}

export const sum = <T>(rows: T[], amount: (r: T) => number) => rows.reduce((total, row) => total + (amount(row) || 0), 0);

export function asCsv(rows: (string | number)[][]): string {
  return rows
    .map((row) =>
      row
        .map((v) => {
          const plain = String(v).replaceAll('"', '""');
          return '"' + (typeof v === 'string' && /^\s*[=+@-]/.test(v) ? "'" : '') + plain + '"';
        })
        .join(','),
    )
    .join('\r\n');
}

export function settlementBatches(entries: Pick<Entry, 'partnerId' | 'currency' | 'commission' | 'held'>[]) {
  const totals = new Map<string, { partnerId: string; currency: string; amount: number; held: boolean }>();
  for (const entry of entries) {
    const key = entry.partnerId + '-' + entry.currency;
    const prior = totals.get(key);
    totals.set(key, {
      partnerId: entry.partnerId,
      currency: entry.currency,
      amount: (prior?.amount ?? 0) + entry.commission,
      held: Boolean(entry.held || prior?.held),
    });
  }
  return totals;
}

export function shortUrl(host: string, slug: string) {
  if (!/^[a-z0-9.-]+(?::\d+)?$/i.test(host) || !/^[a-z0-9][a-z0-9_-]{1,62}$/.test(slug)) return '';
  try {
    return new URL('https://' + host + '/r/' + slug).href;
  } catch {
    return '';
  }
}

export function partnerLinks(
  settings: Pick<Settings, 'siteUrl' | 'linkHost'>,
  partner: Pick<Partner, 'accountId' | 'code'> & { terms: Pick<Terms, 'canRecruit'> },
  campaigns: Pick<Campaign, 'partnerId' | 'archived' | 'kind' | 'slug'>[],
) {
  const recruit = partner.terms.canRecruit && campaigns.find((c) => c.partnerId === partner.accountId && c.kind === 'recruit' && !c.archived);
  return {
    referral: shortUrl(settings.linkHost, partner.code) || shareUrl(settings, partner.code),
    recruitment: recruit ? shortUrl(settings.linkHost, recruit.slug) : '',
  };
}

type ReviewFields = Pick<Entry, 'held' | 'rejected' | 'payoutId'>;

// Refunds of settled sales arrive as separate eligible negative entries.
export function commissionState(entry: ReviewFields) {
  if (entry.payoutId) return 'settled';
  if (entry.rejected) return 'rejected';
  if (entry.held) return 'held';
  return 'outstanding';
}

export function earned(entry: ReviewFields) {
  const status = commissionState(entry);
  return status === 'settled' || status === 'outstanding';
}

export function paymentReview(entries: (ReviewFields & Pick<Entry, 'partnerId' | 'commission' | 'currency'>)[]) {
  const unpaid = entries.filter((e) => !e.payoutId);
  const all = settlementBatches(unpaid);
  const accepted = settlementBatches(unpaid.filter(earned));
  const held = settlementBatches(unpaid.filter((e) => commissionState(e) === 'held'));
  const rejected = settlementBatches(unpaid.filter((e) => commissionState(e) === 'rejected'));
  return new Map(
    [...all].map(([key, { partnerId, currency }]) => [
      key,
      {
        partnerId,
        currency,
        amount: accepted.get(key)?.amount ?? 0,
        underReview: held.get(key)?.amount ?? 0,
        denied: rejected.get(key)?.amount ?? 0,
        hasHolds: held.has(key),
        hasRejections: rejected.has(key),
      },
    ]),
  );
}
