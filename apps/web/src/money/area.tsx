// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { ArrowLeftRight, Banknote, BellRing, Boxes, Brush, CalendarCheck, ChartLine, CreditCard, FileBarChart, FileClock, FileSignature, FileStack, FileText, Gift, HandCoins, Images, Link2, Mail, MessageSquareQuote, Package, Percent, PhoneCall, Plug, Repeat, RefreshCw, Settings, Signpost, ShoppingBag, ShoppingCart, Star, TicketPercent, Timer, Truck, UsersRound } from 'lucide-react';
import { lazyPart } from '../areas/lazy.ts';
import type { Area } from '../areas/types.ts';

export const area: Area = {
  recordSide: [{ kinds: ['contact'], component: lazyPart(async () => (await import('./reporting/contact-sources.tsx')).ContactSourcesCard) }],
  settings: [
    { id: 'payment-accounts', group: 'payments', icon: CreditCard, needsApi: true, tool: 'payments.accounts.list', component: lazyPart(async () => (await import('./payments/accounts-section.tsx')).PaymentAccountsSection), home: 'payments/settings/payment-accounts', homeTab: 'money-integrations' },
    { id: 'payment-manual-methods', group: 'payments', icon: Banknote, needsApi: true, tool: 'payments.manual-methods.get', component: lazyPart(async () => (await import('./payments/settings-sections.tsx')).ManualMethodsSection), home: 'payments/settings/payment-manual-methods', homeTab: 'money-payments-settings' },
    { id: 'payment-checkout-theme', group: 'payments', icon: Brush, needsApi: true, tool: 'payments.checkout-theme.get', component: lazyPart(async () => (await import('./payments/checkout-theme-section.tsx')).CheckoutThemeSection), home: 'payments/settings/payment-checkout-theme', homeTab: 'money-payments-settings' },
    { id: 'payment-processing-fees', group: 'payments', icon: HandCoins, needsApi: true, tool: 'payments.processing-fees.get', component: lazyPart(async () => (await import('./payments/processing-fees-section.tsx')).ProcessingFeesSection), home: 'payments/settings/payment-processing-fees', homeTab: 'money-payments-settings' },
    { id: 'payment-invoices', group: 'payments', icon: BellRing, needsApi: true, tool: 'payments.settings.get', component: lazyPart(async () => (await import('./payments/settings-sections.tsx')).InvoiceRemindersSection), home: 'payments/settings/payment-invoices', homeTab: 'money-payments-settings' },
    { id: 'payment-taxes', group: 'payments', icon: Percent, needsApi: true, tool: 'payments.settings.get', component: lazyPart(async () => (await import('./payments/settings-sections.tsx')).TaxesSection), home: 'payments/settings/payment-taxes', homeTab: 'money-payments-settings' },
    { id: 'payment-product-reviews', group: 'payments', icon: Star, needsApi: true, tool: 'payments.product-reviews.settings.get', component: lazyPart(async () => (await import('./payments/product-reviews.tsx')).ProductReviewSettingsSection), home: 'payments/settings/payment-product-reviews', homeTab: 'money-payments-settings' },
    { id: 'payment-shipping', group: 'payments', icon: Truck, needsApi: true, tool: 'payments.shipping.list', component: lazyPart(async () => (await import('./payments/settings-sections.tsx')).ShippingSection), home: 'payments/settings/payment-shipping', homeTab: 'money-payments-settings' },
    { id: 'custom-metrics', group: 'business', icon: ChartLine, needsApi: true, tool: 'metrics.list', component: lazyPart(async () => (await import('./reporting/custom-metrics.tsx')).CustomMetricsSection) },
  ],
  commands: [
    { id: 'money-invoices', path: 'payments', label: 'money.command.invoices', keywords: 'money.command.invoices.keywords', icon: FileText },
    { id: 'money-recurring', path: 'payments?type=recurring', label: 'money.command.recurring', keywords: 'money.command.recurring.keywords', icon: Repeat, under: 'money-invoices' },
    { id: 'money-estimates', path: 'payments?type=estimates', label: 'money.command.estimates', keywords: 'money.command.estimates.keywords', icon: FileClock, under: 'money-invoices' },
    { id: 'money-documents', path: 'payments?type=documents', label: 'money.command.documents', keywords: 'money.command.documents.keywords', icon: FileSignature },
    { id: 'money-document-templates', path: 'payments?type=document-templates', label: 'money.command.documentTemplates', keywords: 'money.command.documentTemplates.keywords', icon: FileStack, under: 'money-documents' },
    { id: 'money-orders', tool: 'payments.orders.list', path: 'payments?type=orders', label: 'money.command.orders', keywords: 'money.command.orders.keywords', icon: ShoppingBag },
    { id: 'money-checkouts', path: 'payments?type=checkouts', label: 'money.command.checkouts', keywords: 'money.command.checkouts.keywords', icon: ShoppingCart, under: 'money-orders' },
    { id: 'money-subscriptions', path: 'payments?type=subscriptions', label: 'money.command.subscriptions', keywords: 'money.command.subscriptions.keywords', icon: RefreshCw },
    { id: 'money-links', path: 'payments?type=links', label: 'money.command.links', keywords: 'money.command.links.keywords', icon: Link2 },
    { id: 'money-transactions', path: 'payments?type=transactions', label: 'money.command.transactions', keywords: 'money.command.transactions.keywords', icon: ArrowLeftRight },
    { id: 'money-products', path: 'payments?type=products', label: 'money.command.products', keywords: 'money.command.products.keywords', icon: Package },
    { id: 'money-inventory', path: 'payments?type=inventory', label: 'money.command.inventory', keywords: 'money.command.inventory.keywords', icon: Boxes, under: 'money-products' },
    { id: 'money-product-reviews', path: 'payments?type=reviews', label: 'money.command.productReviews', keywords: 'money.command.productReviews.keywords', icon: MessageSquareQuote, under: 'money-products' },
    { id: 'money-coupons', path: 'payments?type=coupons', label: 'money.command.coupons', keywords: 'money.command.coupons.keywords', icon: TicketPercent },
    { id: 'money-gift-cards', path: 'payments?type=gift-cards', label: 'money.command.giftCards', keywords: 'money.command.giftCards.keywords', icon: Gift },
    { id: 'money-payments-settings', path: 'payments/settings/payment-invoices', label: 'money.command.paymentsSettings', keywords: 'money.command.paymentsSettings.keywords', icon: Settings },
    { id: 'money-integrations', path: 'payments/settings/payment-accounts', label: 'money.command.integrations', keywords: 'money.command.integrations.keywords', icon: Plug },
    { id: 'money-media', path: 'media', label: 'money.command.media', keywords: 'money.command.media.keywords', icon: Images },
    { id: 'money-email-templates', tool: 'email-templates.list', path: 'email-templates', label: 'money.command.emailTemplates', keywords: 'money.command.emailTemplates.keywords', icon: Mail },
    { id: 'money-reports', path: 'reporting', label: 'money.command.reports', keywords: 'money.command.reports.keywords', icon: FileBarChart },
    { id: 'money-attribution-report', reads: ['contacts.list', 'payments.invoices.list', 'opportunities.list'], path: 'reporting?view=attribution', label: 'money.command.attributionReport', keywords: 'money.command.attributionReport.keywords', icon: Signpost },
    { id: 'money-appointment-report', reads: ['calendars.bookings.list'], path: 'reporting?view=appointments', label: 'money.command.appointmentReport', keywords: 'money.command.appointmentReport.keywords', icon: CalendarCheck },
    { id: 'money-staff-report', reads: ['phone-numbers.list', 'calendars.bookings.list', 'contacts.list', 'opportunities.list', 'conversations.response-report'], path: 'reporting?view=staff', label: 'money.command.staffReport', keywords: 'money.command.staffReport.keywords', icon: UsersRound },
    { id: 'money-call-report', reads: ['phone-numbers.list'], path: 'reporting?view=calls', label: 'money.command.callReport', keywords: 'money.command.callReport.keywords', icon: PhoneCall },
    { id: 'money-conversation-report', reads: ['conversations.response-report'], path: 'reporting?view=conversations', label: 'money.command.conversationReport', keywords: 'money.command.conversationReport.keywords', icon: Timer },
  ],
};
