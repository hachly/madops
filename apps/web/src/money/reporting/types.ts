// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Query } from '../../api/api-context.tsx';
import type { Money } from '../common.tsx';

export const PRESETS = ['today', 'yesterday', 'this-week', 'last-week', 'this-month', 'last-month', 'last-7-days', 'last-30-days', 'last-90-days', 'this-year', 'last-12-months'] as const;
export type Preset = (typeof PRESETS)[number];
export type Period = { preset: Preset } | { from: string; to: string };

export const COMPARES = ['previous-period', 'previous-year'] as const;
export type Compare = (typeof COMPARES)[number];

export function intervalOf(span: { from: string; to: string }): 'day' | 'week' | 'month' {
  const days = (Date.parse(span.to) - Date.parse(span.from)) / 86_400_000;
  return days > 731 ? 'month' : days > 124 ? 'week' : 'day';
}

export type Unit = 'count' | 'money' | 'seconds' | 'ratio';

export interface Figure {
  value: number | null;
  currency: string | null;
  byCurrency: Money[];
}

export function isNothing(figure: Figure): boolean {
  return figure.value === null ? figure.byCurrency.every((m) => m.amountMicros === 0) : figure.value === 0;
}

export function shownComparison(result: MetricResult | null): MetricResult['previous'] {
  const previous = result?.previous ?? null;
  return result && previous && previous.compare !== 'previous-year' && isNothing(result.total) && isNothing(previous.total) ? null : previous;
}

export interface MetricResult {
  metric: string;
  period: { from: string; to: string };
  unit: Unit;
  exact: boolean;
  note?: string | undefined;
  dateName?: string | undefined;
  dateBy?: string | null | undefined;
  total: Figure;
  previous: { compare?: Compare; total: Figure; series?: (Figure & { date: string })[]; change: number | null; trend: 'up' | 'down' | 'flat' } | null;
  rows: (Figure & { key: Record<string, string | null>; names?: Record<string, string> })[];
  series: (Figure & { date: string })[];
  gaps: { from: string; to: string; reason: string }[];
}

export const WIDGET_TYPES = ['number', 'line', 'bar', 'pie', 'funnel', 'table', 'heatmap', 'heading', 'text', 'embed'] as const;
export type LiveListType = 'upcoming-bookings' | 'unread-conversations' | 'my-tasks' | 'low-stock';
export type WidgetType = (typeof WIDGET_TYPES)[number] | 'image' | LiveListType;

export interface Widget {
  id: string;
  type: WidgetType | LiveListType;
  title: string | null;
  metric: string | null;
  period: Period | null;
  compare: boolean;
  breakdowns: string[];
  riseIsGood: boolean;
  dateBy?: 'appointment' | 'booked' | null;
  text: string | null;
  imageFileId: string | null;
  embed: { url: string } | null;
  layout: { x: number; y: number; w: number; h: number };
}

export interface Dashboard {
  id: string;
  name: string;
  version: number;
  ownerId: string | null;
  widgets: Widget[];
  access: 'owner' | 'edit' | 'view';
  shares: { userId?: string; roleId?: string; access: 'view' | 'edit' }[];
  wholeSubAccount: 'view' | 'edit' | null;
  theme: { accent: string; font: string; fromBrand: boolean };
  embeds: { passIdentity: boolean; hosts: string[] };
}

export interface DashboardFigure {
  widgetId: string;
  state: 'ok' | 'broken' | 'missing-metric' | 'static';
  problem: string | null;
  result: MetricResult | null;
  ignored?: ('ownerId' | 'source' | 'calendarId')[];
  good: boolean | null;
  embed: { src: string; sandbox: string } | null;
}

export const REPORT_READS = ['dashboards.list', 'dashboards.get', 'dashboards.preview'] as const;

export type Access = 'owner' | 'edit' | 'view';

export interface Section {
  id: string;
  kind: 'figure' | 'heading' | 'text';
  title: string | null;
  widget: Widget | null;
  text: string | null;
}

export interface Report {
  id: string;
  name: string;
  version: number;
  ownerId: string | null;
  sections: Section[];
  period: Period;
  compare: boolean;
  shares: { userId?: string; roleId?: string; access: 'view' | 'edit' }[];
  createdAt: string;
  access: Access;
}

export interface SectionResult {
  sectionId: string;
  title: string | null;
  state: DashboardFigure['state'];
  problem: string | null;
  result: MetricResult | null;
}

export interface ReportRun {
  reportId: string;
  name: string;
  period: { from: string; to: string };
  sections: SectionResult[];
  clients: { clientId: string; sections: SectionResult[] }[];
}

export interface Recipients {
  userIds: string[];
  emails: string[];
  admins?: boolean;
}

export interface Schedule {
  id: string;
  reportId: string;
  rule: { rule: string; timeZone: string; startsOn: string; startsAt?: string };
  recipients: Recipients;
  clients: { clientId: string; recipients: Recipients }[] | null;
  clientIds: string[] | null;
  status: 'active' | 'paused' | 'needs-owner' | 'awaiting-approval';
  requesterId: string | null;
  unsubscribed: string[];
  nextRunAt: string | null;
  access: Access;
}

export const LIBRARY = ['monthly-summary', 'weekly-calls', 'appointments', 'attribution', 'google-ads', 'meta-ads', 'staff'] as const;

export const REPORTS_READS = ['reports.list', 'reports.get', 'reports.run', 'reports.schedules.list', 'reports.schedules.runs.list'] as const;

export const hiddenByRole = (query: Query<unknown> | undefined): boolean =>
  Boolean(query?.error && query.data === undefined && (query.error.code === 'forbidden' || query.error.fieldMessage('breakdowns') !== null));
