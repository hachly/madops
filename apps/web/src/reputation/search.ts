// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

export const REPUTATION_TABS = ['overview', 'requests', 'reviews', 'video-testimonials', 'widgets', 'listings', 'google-profile', 'settings'] as const;

export type ReputationTab = (typeof REPUTATION_TABS)[number];

export const TAB_PATHS: Record<ReputationTab, string> = {
  overview: '',
  requests: 'requests',
  reviews: 'reviews',
  'video-testimonials': 'video-testimonials',
  widgets: 'widgets',
  listings: 'listings',
  'google-profile': 'google-profile',
  settings: 'settings',
};

const OLD_TYPES: Record<string, ReputationTab> = {
  overview: 'overview',
  reviews: 'reviews',
  requests: 'requests',
  widgets: 'widgets',
  testimonials: 'video-testimonials',
  listings: 'listings',
  competitors: 'overview',
};

export const SETTINGS_SECTIONS = ['reviews-ai', 'review-link', 'sms', 'email', 'whatsapp', 'qr', 'spam', 'integrations'] as const;

export type SettingsSection = (typeof SETTINGS_SECTIONS)[number];

const CHANNELS = ['sms', 'email', 'whatsapp'] as const;
export const REQUEST_STATUSES = ['sent', 'blocked', 'waiting', 'opened', 'clicked', 'feedback', 'reviewed'] as const;
export const VIDEO_VIEWS = ['collectors', 'responses'] as const;
const DAY = /^\d{4}-\d{2}-\d{2}$/;

export interface ReputationSearch {
  site?: string;
  rating?: number;
  replied?: 'yes' | 'no';
  q?: string;
  from?: string;
  to?: string;
  status?: (typeof REQUEST_STATUSES)[number];
  via?: (typeof CHANNELS)[number];
  section?: SettingsSection;
  view?: (typeof VIDEO_VIEWS)[number];
}

export function validateReputationSearch(search: Record<string, unknown>): ReputationSearch {
  const out: ReputationSearch = {};
  if (typeof search['site'] === 'string' && search['site']) out.site = search['site'];
  const rating = Number(search['rating']);
  if (Number.isInteger(rating) && rating >= 1 && rating <= 5) out.rating = rating;
  if (search['replied'] === 'yes' || search['replied'] === 'no') out.replied = search['replied'];
  if (typeof search['q'] === 'string' && search['q']) out.q = search['q'];
  if (typeof search['from'] === 'string' && DAY.test(search['from'])) out.from = search['from'];
  if (typeof search['to'] === 'string' && DAY.test(search['to'])) out.to = search['to'];
  const status = search['status'];
  if (typeof status === 'string' && (REQUEST_STATUSES as readonly string[]).includes(status)) out.status = status as (typeof REQUEST_STATUSES)[number];
  const via = search['via'];
  if (typeof via === 'string' && (CHANNELS as readonly string[]).includes(via)) out.via = via as (typeof CHANNELS)[number];
  const section = search['section'];
  if (typeof section === 'string' && (SETTINGS_SECTIONS as readonly string[]).includes(section)) out.section = section as SettingsSection;
  const view = search['view'];
  if (typeof view === 'string' && (VIDEO_VIEWS as readonly string[]).includes(view)) out.view = view as (typeof VIDEO_VIEWS)[number];
  return out;
}

export function tabOfOldType(search: Record<string, unknown>): ReputationTab | null {
  const type = search['type'];
  return typeof type === 'string' ? (OLD_TYPES[type] ?? null) : null;
}
