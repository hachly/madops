// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const AD_TABS = ['campaigns', 'statistics', 'rules', 'settings'] as const;
export type AdTab = (typeof AD_TABS)[number];

export const AD_STATUSES = ['draft', 'in-review', 'active', 'held', 'paused', 'rejected', 'ended'] as const;
export type AdStatus = (typeof AD_STATUSES)[number];

export const AD_SHOWS = ['here', 'outside'] as const;

export const AD_PERIODS = ['today', 'yesterday', 'this-week', 'last-week', 'this-month', 'last-month', 'last-7-days', 'last-30-days', 'last-90-days', 'this-year', 'last-12-months'] as const;
export type AdPeriodPreset = (typeof AD_PERIODS)[number];

export interface AdsSearch {
  tab?: AdTab;
  networks?: string[];
  status?: AdStatus;
  show?: (typeof AD_SHOWS)[number];
  q?: string;
  period?: AdPeriodPreset;
  from?: string;
  to?: string;
  campaign?: string;
  level?: 'ads' | 'sets';
  part?: string;
  create?: boolean;
}

const DAY = /^\d{4}-\d{2}-\d{2}$/;

const pick = <T extends string>(value: unknown, allowed: readonly T[]): T | undefined => (typeof value === 'string' && (allowed as readonly string[]).includes(value) ? (value as T) : undefined);

const text = (value: unknown): string | undefined => (typeof value === 'string' && value.trim() !== '' ? value : undefined);

export function validateAdsSearch(search: Record<string, unknown>): AdsSearch {
  const out: AdsSearch = {};
  const tab = pick(search['tab'], AD_TABS);
  if (tab) out.tab = tab;
  const networks = search['networks'];
  const list = (Array.isArray(networks) ? networks : [networks]).filter((n): n is string => typeof n === 'string' && n !== '');
  if (list.length > 0) out.networks = list;
  const status = pick(search['status'], AD_STATUSES);
  if (status) out.status = status;
  const show = pick(search['show'], AD_SHOWS);
  if (show) out.show = show;
  const period = pick(search['period'], AD_PERIODS);
  if (period) out.period = period;
  const level = pick(search['level'], ['ads', 'sets'] as const);
  if (level) out.level = level;
  for (const key of ['q', 'campaign', 'part'] as const) {
    const value = text(search[key]);
    if (value) out[key] = value;
  }
  for (const key of ['from', 'to'] as const) {
    const value = search[key];
    if (typeof value === 'string' && DAY.test(value)) out[key] = value;
  }
  if (search['create'] === true || search['create'] === 'true') out.create = true;
  return out;
}

export interface AdEditorSearch {
  set?: string;
  ad?: string;
  review?: boolean;
}

export function validateAdEditorSearch(search: Record<string, unknown>): AdEditorSearch {
  const out: AdEditorSearch = {};
  const set = text(search['set']);
  if (set) out.set = set;
  const ad = text(search['ad']);
  if (ad) out.ad = ad;
  if (search['review'] === true || search['review'] === 'true') out.review = true;
  return out;
}
