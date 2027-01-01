// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { screens } from '../routes/screens.ts';
import { createRoute, lazyRouteComponent } from '@tanstack/react-router';
import { rootRoute, subAccountRoute } from '../routes/base.tsx';
import { validateDocumentSearch, validatePaymentsSearch, validateReportingSearch, validateReviewFormSearch } from './search.ts';

const parent = () => subAccountRoute;

const payments = createRoute({ getParentRoute: parent, path: 'payments', validateSearch: validatePaymentsSearch, component: lazyRouteComponent(screens.payments, 'PaymentsScreen') });
const invoice = createRoute({ getParentRoute: parent, path: 'payments/invoices/$invoiceId', validateSearch: validateDocumentSearch, component: lazyRouteComponent(() => import('./payments/invoice-page.tsx'), 'InvoiceScreen') });
const product = createRoute({ getParentRoute: parent, path: 'payments/products/$productId', component: lazyRouteComponent(() => import('./payments/product-page.tsx'), 'ProductScreen') });
const estimate = createRoute({ getParentRoute: parent, path: 'payments/estimates/$estimateId', validateSearch: validateDocumentSearch, component: lazyRouteComponent(() => import('./payments/estimate-editor.tsx'), 'EstimateScreen') });
const documentDraft = createRoute({ getParentRoute: parent, path: 'payments/documents/$documentId', component: lazyRouteComponent(() => import('./payments/document-editor.tsx'), 'DocumentEditorScreen') });
const documentTemplate = createRoute({ getParentRoute: parent, path: 'payments/documents/templates/$templateId', component: lazyRouteComponent(() => import('./payments/document-editor.tsx'), 'DocumentEditorScreen') });

const emailTemplates = createRoute({ getParentRoute: parent, path: 'email-templates', component: lazyRouteComponent(() => import('./email/templates-page.tsx'), 'EmailTemplatesScreen') });
const emailTemplate = createRoute({ getParentRoute: parent, path: 'email-templates/$templateId', staticData: { focus: true }, component: lazyRouteComponent(() => import('./email/template-editor.tsx'), 'TemplateEditorScreen') });

const reporting = createRoute({ getParentRoute: parent, path: 'reporting', validateSearch: validateReportingSearch, component: lazyRouteComponent(screens.reporting, 'ReportingScreen') });

const media = createRoute({ getParentRoute: parent, path: 'media', component: lazyRouteComponent(screens.media, 'MediaScreen') });

const planCheckout = createRoute({ getParentRoute: () => rootRoute, path: '/plans/$planId', component: lazyRouteComponent(() => import('./payments/plan-checkout.tsx'), 'PlanCheckoutScreen') });

const cardSave = createRoute({ getParentRoute: () => rootRoute, path: '/cards/$token', component: lazyRouteComponent(() => import('./payments/card-save.tsx'), 'CardSaveScreen') });

const trialPage = createRoute({ getParentRoute: () => rootRoute, path: '/trials/$token', component: lazyRouteComponent(() => import('./payments/trial-page.tsx'), 'TrialPageScreen') });

const checkoutPay = createRoute({ getParentRoute: () => rootRoute, path: '/checkouts/$checkoutId', component: lazyRouteComponent(() => import('./payments/checkout-pay.tsx'), 'CheckoutPayScreen') });

const paymentLink = createRoute({ getParentRoute: () => rootRoute, path: '/links/$token', component: lazyRouteComponent(() => import('./payments/link-pay.tsx'), 'PaymentLinkScreen') });

const invoicePay = createRoute({ getParentRoute: () => rootRoute, path: '/invoices/$token', component: lazyRouteComponent(() => import('./payments/invoice-pay.tsx'), 'InvoicePayScreen') });

const estimatePage = createRoute({ getParentRoute: () => rootRoute, path: '/estimates/$token', component: lazyRouteComponent(() => import('./payments/estimate-page.tsx'), 'EstimatePageScreen') });

const documentSign = createRoute({ getParentRoute: () => rootRoute, path: '/documents/$token', component: lazyRouteComponent(() => import('./payments/document-sign.tsx'), 'DocumentSignScreen') });

const purchaseReview = createRoute({ getParentRoute: () => rootRoute, path: '/purchase-review/$token', component: lazyRouteComponent(() => import('./payments/review-form.tsx'), 'PurchaseReviewScreen') });

const productReview = createRoute({ getParentRoute: () => rootRoute, path: '/product-review/$productId', validateSearch: validateReviewFormSearch, component: lazyRouteComponent(() => import('./payments/review-form.tsx'), 'ProductReviewScreen') });

export const routes = [payments, invoice, documentTemplate, documentDraft, media, emailTemplates, emailTemplate, reporting, product, estimate] as const;
export const rootRoutes = [planCheckout, cardSave, trialPage, checkoutPay, paymentLink, invoicePay, estimatePage, documentSign, purchaseReview, productReview] as const;
