// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { DashboardState } from '../money/reporting/dashboard-part.tsx';
import { validateReportingSearch } from '../money/search.ts';

export function validateHomeSearch(search: Record<string, unknown>): DashboardState {
  const read = validateReportingSearch(search);
  return {
    ...(read.dashboard !== undefined ? { dashboard: read.dashboard } : {}),
    ...(read.period !== undefined ? { period: read.period } : {}),
    ...(read.from !== undefined ? { from: read.from } : {}),
    ...(read.to !== undefined ? { to: read.to } : {}),
    ...(read.compare !== undefined ? { compare: read.compare } : {}),
    ...(read.owner !== undefined ? { owner: read.owner } : {}),
    ...(read.source !== undefined ? { source: read.source } : {}),
    ...(read.calendar !== undefined ? { calendar: read.calendar } : {}),
  };
}

export const CLIENT_SORTS = ['needsAttention', 'name', 'createdAt', 'lastStaffSignInAt', 'billingState', 'nextChargeAt'] as const;
export const CLIENT_BILLING_STATES = ['past-due', 'awaiting-payment', 'paused', 'cancelling', 'trialing', 'active', 'none'] as const;
export const CLIENT_PAGE_SIZES = [20, 50, 100] as const;

export interface ClientsSearch {
  q?: string;
  plan?: string;
  tag?: string;
  show?: 'paused' | 'trash';
  create?: boolean;
  billing?: (typeof CLIENT_BILLING_STATES)[number];
  sort?: (typeof CLIENT_SORTS)[number];
  dir?: 'asc' | 'desc';
  size?: (typeof CLIENT_PAGE_SIZES)[number];
  pages?: string[];
}

export function validateClientsSearch(search: Record<string, unknown>): ClientsSearch {
  const text = (key: string) => (typeof search[key] === 'string' && search[key] ? { [key]: search[key] } : {});
  const billing = CLIENT_BILLING_STATES.find((s) => s === search['billing']);
  const sort = CLIENT_SORTS.find((s) => s === search['sort']);
  const size = CLIENT_PAGE_SIZES.find((n) => n === Number(search['size']));
  const pages = Array.isArray(search['pages']) ? search['pages'].filter((c): c is string => typeof c === 'string' && c !== '') : [];
  return {
    ...text('q'),
    ...text('plan'),
    ...text('tag'),
    ...(search['show'] === 'paused' || search['show'] === 'trash' ? { show: search['show'] } : {}),
    ...(search['create'] === true || search['create'] === 1 || search['create'] === '1' || search['create'] === 'true' ? { create: true } : {}),
    ...(billing ? { billing } : {}),
    ...(sort ? { sort, dir: search['dir'] === 'desc' ? ('desc' as const) : ('asc' as const) } : {}),
    ...(size && size !== CLIENT_PAGE_SIZES[0] ? { size } : {}),
    ...(pages.length ? { pages } : {}),
  };
}

export const CLIENT_TABS = ['details', 'features', 'plan', 'rebilling', 'team', 'handover'] as const;
export type ClientTab = (typeof CLIENT_TABS)[number];

export interface ClientSearch {
  tab?: Exclude<ClientTab, 'details'>;
}

export function validateClientSearch(search: Record<string, unknown>): ClientSearch {
  const tab = CLIENT_TABS.find((id) => id === search['tab']);
  return tab === undefined || tab === 'details' ? {} : { tab };
}

export interface SnapshotsSearch {
  create?: boolean;
  import?: string;
}

export function validateSnapshotsSearch(search: Record<string, unknown>): SnapshotsSearch {
  const token = search['import'];
  return {
    ...(search['create'] === true || search['create'] === '1' || search['create'] === 1 || search['create'] === 'true' ? { create: true } : {}),
    ...(typeof token === 'string' && token.trim() !== '' ? { import: token.trim() } : {}),
  };
}

export interface WalletSearch {
  topUp?: boolean;
  caps?: boolean;
  clientWallet?: boolean;
  back?: string;
}

export function validateWalletSearch(search: Record<string, unknown>): WalletSearch {
  const back = appPath(search['back']);
  return {
    ...(search['clientWallet'] === true || search['clientWallet'] === 'true' ? { clientWallet: true } : {}),
    ...(search['topUp'] === true || search['topUp'] === 'true' || search['topUp'] === 1 || search['topUp'] === '1' ? { topUp: true } : {}),
    ...(search['caps'] === true || search['caps'] === 'true' ? { caps: true } : {}),
    ...(back === undefined ? {} : { back }),
  };
}

export function appPath(value: unknown): string | undefined {
  if (typeof value !== 'string' || value.length > 2000 || !value.startsWith('/') || value.startsWith('//')) return undefined;
  // eslint-disable-next-line no-control-regex
  if (/[\\\u0000-\u001f\u007f]/.test(value)) return undefined;
  try {
    const base = 'https://app.invalid';
    const url = new URL(value, base);
    return url.origin === base ? value : undefined;
  } catch {
    return undefined;
  }
}

export interface TemplatesSearch {
  type?: string;
  client?: string;
}

export function validateTemplatesSearch(search: Record<string, unknown>): TemplatesSearch {
  const type = search['type'];
  const client = search['client'];
  return { ...(typeof type === 'string' && type !== '' ? { type } : {}), ...(typeof client === 'string' && client !== '' ? { client } : {}) };
}
