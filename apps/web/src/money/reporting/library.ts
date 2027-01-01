// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import type { MessageKey } from '../../i18n/translator.ts';

export type WidgetInput = NonNullable<ToolInput<'dashboards.create'>['widgets']>[number];

export interface Preset {
  id: string;
  type: 'number' | 'line' | 'bar' | 'pie' | 'funnel' | 'table' | 'heatmap' | 'upcoming-bookings' | 'unread-conversations' | 'my-tasks' | 'low-stock';
  metric?: string;
  breakdowns?: string[];
  w: number;
  title: MessageKey;
}

export const WIDGET_MODULES = ['contacts', 'opportunities', 'payments', 'memberships', 'conversations', 'calls', 'calendars', 'reputation', 'ads', 'sites'] as const;
export type WidgetModule = (typeof WIDGET_MODULES)[number];

const kpi = (id: string, metric: string, title: MessageKey, w = 3): Preset => ({ id, type: 'number', metric, w, title });

export const LIVE_PRESETS: readonly Preset[] = [
  { id: 'upcoming-bookings', type: 'upcoming-bookings', w: 4, title: 'home.bookings' },
  { id: 'unread-conversations', type: 'unread-conversations', w: 4, title: 'home.unreadTitle' },
  { id: 'my-tasks', type: 'my-tasks', w: 4, title: 'home.myTasks' },
];

export const WIDGET_PRESETS: Readonly<Record<WidgetModule, readonly Preset[]>> = {
  contacts: [
    kpi('new-contacts', 'contacts.new', 'money.report.w.newContacts', 4),
    kpi('opt-ins', 'sites.opt-ins', 'money.report.w.optIns', 4),
    kpi('form-submissions', 'sites.form-submissions', 'money.report.w.formSubmissions', 4),
    { id: 'contacts-trend', type: 'line', metric: 'contacts.new', w: 8, title: 'money.report.w.contactsTrend' },
    { id: 'contacts-by-source', type: 'pie', metric: 'contacts.new', breakdowns: ['source'], w: 4, title: 'money.report.w.contactsBySource' },
    { id: 'contacts-by-owner', type: 'table', metric: 'contacts.new', breakdowns: ['ownerId'], w: 6, title: 'money.report.w.contactsByOwner' },
    { id: 'contacts-by-campaign', type: 'bar', metric: 'contacts.new', breakdowns: ['utmCampaign'], w: 6, title: 'money.report.w.contactsByCampaign' },
    { id: 'contacts-source-owner', type: 'heatmap', metric: 'contacts.new', breakdowns: ['source', 'ownerId'], w: 12, title: 'money.report.w.contactsSourceOwner' },
  ],
  opportunities: [
    kpi('won-revenue', 'opportunities.won-revenue', 'money.report.w.wonRevenue', 6),
    kpi('new-contacts', 'contacts.new', 'money.report.w.newContacts', 6),
    { id: 'revenue-trend', type: 'line', metric: 'opportunities.won-revenue', w: 12, title: 'money.report.w.revenueTrend' },
    { id: 'revenue-by-owner', type: 'table', metric: 'opportunities.won-revenue', breakdowns: ['ownerId'], w: 6, title: 'money.report.w.revenueByOwner' },
    { id: 'revenue-by-source', type: 'pie', metric: 'opportunities.won-revenue', breakdowns: ['source'], w: 6, title: 'money.report.w.revenueBySource' },
    { id: 'revenue-pipeline-owner', type: 'bar', metric: 'opportunities.won-revenue', breakdowns: ['pipelineId', 'ownerId'], w: 12, title: 'money.report.w.revenuePipelineOwner' },
  ],
  payments: [
    kpi('net-sales', 'payments.net', 'money.report.w.netSales', 4),
    kpi('payments', 'payments.count', 'money.report.w.payments', 4),
    kpi('refunds', 'payments.refunded', 'money.report.w.refunds', 4),
    { id: 'net-sales-trend', type: 'line', metric: 'payments.net', w: 12, title: 'money.report.w.netSalesTrend' },
    { id: 'best-by-sales', type: 'table', metric: 'payments.product-sales', breakdowns: ['productId'], w: 6, title: 'money.report.w.bestBySales' },
    { id: 'best-by-units', type: 'table', metric: 'payments.units-sold', breakdowns: ['productId'], w: 6, title: 'money.report.w.bestByUnits' },
    { id: 'low-stock', type: 'low-stock', w: 4, title: 'home.lowStock' },
    { id: 'payments-by-day', type: 'bar', metric: 'payments.count', w: 6, title: 'money.report.w.paymentsByDay' },
    { id: 'refunds-trend', type: 'line', metric: 'payments.refunded', w: 6, title: 'money.report.w.refundsTrend' },
  ],
  memberships: [
    kpi('members', 'memberships.members', 'money.report.w.members', 4),
    kpi('members-joined', 'memberships.joined', 'money.report.w.membersJoined', 4),
    kpi('members-left', 'memberships.left', 'money.report.w.membersLeft', 4),
    { id: 'members-trend', type: 'line', metric: 'memberships.members', w: 8, title: 'money.report.w.membersTrend' },
    { id: 'left-by-reason', type: 'pie', metric: 'memberships.left', breakdowns: ['reason'], w: 4, title: 'money.report.w.leftByReason' },
  ],
  conversations: [
    kpi('received', 'conversations.messages-received', 'money.report.w.messagesReceived', 6),
    kpi('sent', 'conversations.messages-sent', 'money.report.w.messagesSent', 6),
    { id: 'received-trend', type: 'line', metric: 'conversations.messages-received', w: 8, title: 'money.report.w.receivedTrend' },
    { id: 'received-by-channel', type: 'pie', metric: 'conversations.messages-received', breakdowns: ['channel'], w: 4, title: 'money.report.w.receivedByChannel' },
  ],
  calls: [
    kpi('calls', 'calls.count', 'money.report.w.calls', 4),
    kpi('answered', 'calls.answered', 'money.report.w.answeredCalls', 4),
    kpi('answer-rate', 'calls.answer-rate', 'money.report.w.answerRate', 4),
    kpi('talk-time', 'calls.talk-seconds', 'money.report.w.talkTime', 4),
    kpi('average-talk', 'calls.average-talk-seconds', 'money.report.w.averageTalk', 4),
    kpi('first-time-callers', 'calls.first-time-callers', 'money.report.w.firstTimeCallers', 4),
    { id: 'calls-trend', type: 'line', metric: 'calls.count', w: 8, title: 'money.report.w.callsTrend' },
    { id: 'calls-by-source', type: 'pie', metric: 'calls.count', breakdowns: ['source'], w: 4, title: 'money.report.w.callsBySource' },
    { id: 'calls-by-status', type: 'bar', metric: 'calls.count', breakdowns: ['status'], w: 6, title: 'money.report.w.callsByStatus' },
    { id: 'calls-by-user', type: 'table', metric: 'calls.count', breakdowns: ['userId'], w: 6, title: 'money.report.w.callsByUser' },
    { id: 'talk-time-by-user', type: 'table', metric: 'calls.talk-seconds', breakdowns: ['userId'], w: 6, title: 'money.report.w.talkTimeByUser' },
    { id: 'calls-direction-status', type: 'bar', metric: 'calls.count', breakdowns: ['direction', 'status'], w: 6, title: 'money.report.w.callsDirectionStatus' },
  ],
  calendars: [
    kpi('bookings', 'calendars.bookings', 'money.report.w.bookings', 6),
    kpi('bookers', 'calendars.unique-bookers', 'money.report.w.bookers', 6),
    { id: 'bookings-trend', type: 'line', metric: 'calendars.bookings', w: 8, title: 'money.report.w.bookingsTrend' },
    { id: 'bookings-by-status', type: 'pie', metric: 'calendars.bookings', breakdowns: ['status'], w: 4, title: 'money.report.w.bookingsByStatus' },
    { id: 'bookings-by-calendar', type: 'table', metric: 'calendars.bookings', breakdowns: ['calendarId'], w: 6, title: 'money.report.w.bookingsByCalendar' },
    { id: 'bookings-by-user', type: 'table', metric: 'calendars.bookings', breakdowns: ['userId'], w: 6, title: 'money.report.w.bookingsByUser' },
    { id: 'bookings-user-status', type: 'heatmap', metric: 'calendars.bookings', breakdowns: ['userId', 'status'], w: 12, title: 'money.report.w.bookingsUserStatus' },
  ],
  reputation: [
    kpi('reviews', 'reputation.reviews', 'money.report.w.reviews'),
    kpi('rating', 'reputation.average-rating', 'money.report.w.rating'),
    kpi('reply-rate', 'reputation.reply-rate', 'money.report.w.replyRate'),
    kpi('reply-time', 'reputation.reply-time', 'money.report.w.replyTime'),
    { id: 'reviews-trend', type: 'line', metric: 'reputation.reviews', w: 8, title: 'money.report.w.reviewsTrend' },
    { id: 'reviews-by-rating', type: 'pie', metric: 'reputation.reviews', breakdowns: ['rating'], w: 4, title: 'money.report.w.reviewsByRating' },
    { id: 'reviews-by-site', type: 'bar', metric: 'reputation.reviews', breakdowns: ['site'], w: 6, title: 'money.report.w.reviewsBySite' },
    { id: 'requests-trend', type: 'bar', metric: 'reputation.requests-sent', w: 6, title: 'money.report.w.requestsTrend' },
  ],
  ads: [
    kpi('spend', 'ads.spend', 'money.report.w.adSpend', 4),
    kpi('ad-contacts', 'ads.new-contacts', 'money.report.w.adContacts', 4),
    kpi('cost-per-contact', 'ads.cost-per-new-contact', 'money.report.w.costPerContact', 4),
    { id: 'spend-trend', type: 'line', metric: 'ads.spend', w: 8, title: 'money.report.w.spendTrend' },
    { id: 'contacts-by-campaign', type: 'table', metric: 'ads.new-contacts', breakdowns: ['campaignId'], w: 4, title: 'money.report.w.adContactsByCampaign' },
    { id: 'spend-by-campaign', type: 'bar', metric: 'ads.spend', breakdowns: ['campaignId'], w: 6, title: 'money.report.w.spendByCampaign' },
    { id: 'ad-contacts-trend', type: 'bar', metric: 'ads.new-contacts', w: 6, title: 'money.report.w.adContactsTrend' },
  ],
  sites: [
    kpi('views', 'sites.page-views', 'money.report.w.pageViews'),
    kpi('visitors', 'sites.unique-visitors', 'money.report.w.visitors'),
    kpi('opt-ins', 'sites.opt-ins', 'money.report.w.optIns'),
    kpi('conversion', 'sites.conversion-rate', 'money.report.w.conversion'),
    { id: 'views-trend', type: 'line', metric: 'sites.page-views', w: 8, title: 'money.report.w.viewsTrend' },
    { id: 'funnel-steps', type: 'funnel', metric: 'sites.page-views', breakdowns: ['step'], w: 4, title: 'money.report.w.funnelSteps' },
    { id: 'views-by-page', type: 'table', metric: 'sites.page-views', breakdowns: ['pageId'], w: 6, title: 'money.report.w.viewsByPage' },
    { id: 'submissions-by-form', type: 'bar', metric: 'sites.form-submissions', breakdowns: ['formId'], w: 6, title: 'money.report.w.submissionsByForm' },
  ],
};

const HEIGHT: Record<Preset['type'], number> = { number: 3, line: 4, bar: 4, pie: 4, funnel: 4, table: 4, heatmap: 5, 'upcoming-bookings': 4, 'unread-conversations': 4, 'my-tasks': 4, 'low-stock': 4 };

export function widgetsOf(presets: readonly Preset[], readable: ReadonlySet<string>, t: (key: MessageKey) => string): WidgetInput[] {
  let x = 0;
  let y = 0;
  let row = 0;
  return presets
    .filter((p) => p.metric === undefined || readable.has(p.metric))
    .map((p) => {
      if (x + p.w > 12) {
        y += row;
        x = 0;
        row = 0;
      }
      const h = HEIGHT[p.type];
      const widget: WidgetInput = {
        type: p.type,
        ...(p.metric !== undefined ? { metric: p.metric, title: t(p.title) } : {}),
        ...(p.breakdowns ? { breakdowns: p.breakdowns } : {}),
        ...(p.type === 'number' || p.type === 'line' ? { compare: true } : {}),
        layout: { x, y, w: p.w, h },
      };
      x += p.w;
      row = Math.max(row, h);
      return widget;
    });
}

export function libraryByModule(): { module: WidgetModule | 'overview'; presets: Preset[] }[] {
  const seen = new Set<string>();
  return [
    { module: 'overview' as const, presets: [...LIVE_PRESETS] },
    ...WIDGET_MODULES.map((module) => ({
    module,
    presets: WIDGET_PRESETS[module].filter((p) => {
      const key = `${p.type} ${p.metric ?? ''} ${(p.breakdowns ?? []).join(',')}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    }),
  }))];
}

type SavedWidget = ToolOutput<'dashboard-templates.list'>['templates'][number]['widgets'][number];
export function widgetInputOf(w: SavedWidget): WidgetInput {
  return {
    type: w.type,
    ...(w.title !== null ? { title: w.title } : {}),
    ...(w.metric !== null ? { metric: w.metric } : {}),
    ...(w.period !== null ? { period: w.period } : {}),
    compare: w.compare,
    breakdowns: w.breakdowns,
    ...(w.filter !== null && w.filter !== undefined ? { filter: w.filter } : {}),
    riseIsGood: w.riseIsGood,
    ...(w.dateBy ? { dateBy: w.dateBy } : {}),
    columns: w.columns,
    ...(w.text !== null ? { text: w.text } : {}),
    ...(w.imageFileId !== null ? { imageFileId: w.imageFileId } : {}),
    ...(w.embed !== null ? { embed: w.embed } : {}),
    layout: w.layout,
  };
}

export function fromTemplate(widgets: readonly WidgetInput[], readable: ReadonlySet<string>): WidgetInput[] {
  let x = 0;
  let y = 0;
  let row = 0;
  return [...widgets]
    .filter((w) => w.metric === undefined || readable.has(w.metric))
    .sort((a, b) => (a.layout?.y ?? 0) - (b.layout?.y ?? 0) || (a.layout?.x ?? 0) - (b.layout?.x ?? 0))
    .map((w) => {
      const width = w.layout?.w ?? 6;
      const height = w.layout?.h ?? 4;
      if (x + width > 12) {
        y += row;
        x = 0;
        row = 0;
      }
      const placed: WidgetInput = { ...w, layout: { x, y, w: width, h: height } };
      x += width;
      row = Math.max(row, height);
      return placed;
    });
}
