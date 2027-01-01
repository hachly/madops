// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { COMPARES, PRESETS, type Compare, type Preset } from './reporting/types.ts';

export interface ReportingSearch {
  view?: View;
  dashboard?: string;
  report?: string;
  period?: Preset;
  from?: string;
  to?: string;
  compare?: Compare;
  owner?: string;
  source?: string;
  calendar?: string;
  dateBy?: 'booked';
  model?: 'latest';
  direction?: 'inbound' | 'outbound';
  number?: string;
}

export type ReportingSearchChange = { [K in keyof ReportingSearch]?: ReportingSearch[K] | undefined };

const DAY = /^\d{4}-\d{2}-\d{2}$/;
const text = (v: unknown) => (typeof v === 'string' && v.trim() !== '' ? v : undefined);

export const REPORTING_VIEWS = ['dashboards', 'reports', 'agency', 'appointments', 'attribution', 'staff', 'calls', 'conversations'] as const;

export type View = (typeof REPORTING_VIEWS)[number];

export function validateReportingSearch(search: Record<string, unknown>): ReportingSearch {
  const period = search['period'];
  return {
    ...(search['view'] === 'agency' || search['view'] === 'reports' || search['view'] === 'appointments' || search['view'] === 'attribution' || search['view'] === 'staff' || search['view'] === 'calls' || search['view'] === 'conversations' ? { view: search['view'] } : {}),
    ...(typeof search['dashboard'] === 'string' ? { dashboard: search['dashboard'] } : {}),
    ...(typeof search['report'] === 'string' && search['report'] ? { report: search['report'] } : {}),
    ...(typeof period === 'string' && (PRESETS as readonly string[]).includes(period) ? { period: period as Preset } : {}),
    ...(typeof search['from'] === 'string' && DAY.test(search['from']) ? { from: search['from'] } : {}),
    ...(typeof search['to'] === 'string' && DAY.test(search['to']) ? { to: search['to'] } : {}),
    ...(COMPARES.find((c) => c === search['compare']) ? { compare: search['compare'] as Compare } : {}),
    ...(text(search['owner']) ? { owner: text(search['owner']) as string } : {}),
    ...(text(search['source']) ? { source: text(search['source']) as string } : {}),
    ...(text(search['calendar']) ? { calendar: text(search['calendar']) as string } : {}),
    ...(search['dateBy'] === 'booked' ? { dateBy: 'booked' as const } : {}),
    ...(search['model'] === 'latest' ? { model: 'latest' as const } : {}),
    ...(search['direction'] === 'inbound' || search['direction'] === 'outbound' ? { direction: search['direction'] } : {}),
    ...(text(search['number']) ? { number: text(search['number']) as string } : {}),
  };
}

export const PAYMENT_TYPES = ['invoices', 'recurring', 'estimates', 'documents', 'document-templates', 'orders', 'checkouts', 'subscriptions', 'transactions', 'links', 'products', 'coupons', 'gift-cards', 'inventory', 'reviews'] as const;

export type PaymentType = (typeof PAYMENT_TYPES)[number];

export interface PaymentsSearch {
  type?: PaymentType;
}

export function validatePaymentsSearch(search: Record<string, unknown>): PaymentsSearch {
  const type = search['type'];
  return typeof type === 'string' && (PAYMENT_TYPES as readonly string[]).includes(type) ? { type: type as PaymentType } : {};
}

export interface ReviewFormSearch {
  edit?: string;
}

export function validateReviewFormSearch(search: Record<string, unknown>): ReviewFormSearch {
  const edit = search['edit'];
  return typeof edit === 'string' && /^[A-Za-z0-9_-]{16,64}$/.test(edit) ? { edit } : {};
}

export interface DocumentSearch {
  contactId?: string;
  opportunityId?: string;
}

const RECORD_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function validateDocumentSearch(search: Record<string, unknown>): DocumentSearch {
  const { contactId, opportunityId } = search;
  return {
    ...(typeof contactId === 'string' && RECORD_ID.test(contactId) ? { contactId } : {}),
    ...(typeof opportunityId === 'string' && RECORD_ID.test(opportunityId) ? { opportunityId } : {}),
  };
}
