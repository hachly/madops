// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { deferred } from './deferred.ts';

export const projectTemplate = deferred(async () => (await import('../tasks/templates.tsx')).FromTemplateButton);

export const marketingTabs = {
  audiences: deferred(async () => (await import('../marketing/ad-accounts-section.tsx')).AdAudiences),
  affiliates: deferred(async () => (await import('../marketing/affiliates.tsx')).AffiliateManager),
  prospecting: deferred(async () => (await import('../marketing/prospecting.tsx')).Prospecting),
  'email-rss': deferred(async () => (await import('../marketing/email-rss.tsx')).RssEmails),
  'email-stats': deferred(async () => (await import('../marketing/email-stats.tsx')).EmailStatistics),
  'trigger-links': deferred(async () => (await import('../marketing/trigger-links.tsx')).TriggerLinks),
};

export const paymentTabs = {
  recurring: deferred(async () => (await import('../money/payments/recurring.tsx')).RecurringList),
  documents: deferred(async () => (await import('../money/payments/documents.tsx')).DocumentsList),
  'document-templates': deferred(async () => (await import('../money/payments/documents.tsx')).TemplatesList),
  orders: deferred(async () => (await import('../money/payments/order-lists.tsx')).OrdersList),
  checkouts: deferred(async () => (await import('../money/payments/order-lists.tsx')).CheckoutsList),
  subscriptions: deferred(async () => (await import('../money/payments/ledger-lists.tsx')).SubscriptionsList),
  links: deferred(async () => (await import('../money/payments/links-list.tsx')).PaymentLinksList),
  transactions: deferred(async () => (await import('../money/payments/ledger-lists.tsx')).TransactionsList),
  products: deferred(async () => (await import('../money/payments/catalogue.tsx')).ProductsList),
  inventory: deferred(async () => (await import('../money/payments/catalogue.tsx')).InventoryList),
  reviews: deferred(async () => (await import('../money/payments/product-reviews.tsx')).ProductReviewsList),
  coupons: deferred(async () => (await import('../money/payments/promotions.tsx')).CouponsList),
  'gift-cards': deferred(async () => (await import('../money/payments/promotions.tsx')).GiftCardsList),
};

export const reportingTabs = {
  staff: deferred(async () => (await import('../money/reporting/staff-report.tsx')).StaffReport),
  appointments: deferred(async () => (await import('../money/reporting/appointment-report.tsx')).AppointmentReport),
  attribution: deferred(async () => (await import('../money/reporting/attribution-report.tsx')).AttributionReport),
  calls: deferred(async () => (await import('../money/reporting/call-report.tsx')).CallReport),
  conversations: deferred(async () => (await import('../messaging/inbox-analytics.tsx')).ConversationReport),
};

export const reportPage = deferred(async () => (await import('../money/reporting/reports.tsx')).ReportPage);

function prepareFor(tabs: Readonly<Record<string, { prepare: () => void }>>, key: string | null) {
  return key && Object.hasOwn(tabs, key) ? tabs[key]?.prepare : undefined;
}

export function tabIntent(page: string, search: string): (() => void) | undefined {
  if (!search) return;
  if (page === 'tasks' && new URLSearchParams(search).get('view') === 'projects') return projectTemplate.prepare;
  if (page === 'marketing') return prepareFor(marketingTabs, new URLSearchParams(search).get('type'));
  if (page === 'payments') return prepareFor(paymentTabs, new URLSearchParams(search).get('type'));
  if (page === 'reporting') {
    const params = new URLSearchParams(search);
    return prepareFor(reportingTabs, params.get('view')) ?? (params.get('report') ? reportPage.prepare : undefined);
  }
  return undefined;
}
