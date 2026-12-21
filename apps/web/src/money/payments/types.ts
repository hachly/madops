// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Money } from '../common.tsx';

export type InvoiceStatus = 'draft' | 'sent' | 'processing' | 'partly-paid' | 'paid' | 'refunded' | 'partly-refunded' | 'overdue' | 'void';
export const INVOICE_STATUSES: readonly InvoiceStatus[] = ['draft', 'sent', 'processing', 'partly-paid', 'paid', 'partly-refunded', 'refunded', 'overdue', 'void'];
export type PaymentMethod = 'card' | 'apple-pay' | 'google-pay' | 'bank-debit' | 'bank-transfer' | 'pay-later';

export interface Line {
  id: string;
  kind: 'item' | 'late-fee';
  productId: string | null;
  priceId: string | null;
  description: string;
  quantity: number;
  unitAmount: Money;
  discount: Money | null;
  taxRateId: string | null;
  taxRateBps: number;
  tax: Money;
  total: Money;
  optional: boolean;
}

export interface Discount {
  amount: Money | null;
  bps: number | null;
}

export interface Tips {
  percentBps: number[] | null;
  amounts: Money[] | null;
}

export interface PaymentPart {
  id: string;
  dueOn: string;
  amount: Money;
  fee: Money;
  bps: number | null;
  paid: Money;
  status: 'paid' | 'partly-paid' | 'due' | 'overdue' | 'upcoming';
}

export interface LateFee {
  kind: 'none' | 'amount' | 'percent';
  amount: Money | null;
  bps: number | null;
  graceDays: number;
  every: { count: number; unit: 'day' | 'month' } | null;
  max: Money | null;
}

export interface InvoiceAttachment {
  fileId: string;
  name: string;
  contentType: string;
  size: number;
}

export interface Invoice {
  id: string;
  number: string;
  name: string | null;
  contactId: string;
  companyId: string | null;
  opportunityId: string | null;
  status: InvoiceStatus;
  currency: string;
  lines: Line[];
  subtotal: Money;
  tax: Money;
  total: Money;
  amountPaid: Money;
  amountRefunded: Money;
  amountDue: Money;
  issuedOn: string;
  dueOn: string;
  allowPartial: boolean;
  methods: PaymentMethod[];
  paymentAccountId: string | null;
  payUrl: string;
  sentAt: string | null;
  voidedAt: string | null;
  createdAt: string;
  terms: string | null;
  discount: Discount | null;
  discountTotal: Money;
  automaticTax: boolean | null;
  tips: Tips | null;
  paymentSchedule: PaymentPart[] | null;
  nextDueOn: string;
  lateFee: LateFee | null;
  attachments: InvoiceAttachment[];
}

export interface SendResult {
  channel: 'email' | 'sms';
  sent: boolean;
  reason: string | null;
}

export type EstimateStatus = 'draft' | 'sent' | 'accepted' | 'declined' | 'expired';

export interface Estimate {
  id: string;
  number: string;
  status: EstimateStatus;
  lines: Line[];
  total: Money;
  expiresOn: string;
  convertToInvoice: boolean;
  recipients: { contactId: string; url: string | null }[];
  answeredBy: string | null;
  declineReason: string | null;
  invoiceId: string | null;
  createdAt: string;
}

export interface Price {
  id: string;
  amount: Money;
  recurring: { interval: 'day' | 'week' | 'month' | 'year'; every: number } | null;
  active: boolean;
}

export interface Product {
  id: string;
  name: string;
  description: string | null;
  imageUrl: string | null;
  collection: string | null;
  taxCode: string | null;
  seo: { title: string | null; description: string | null; handle: string | null };
  prices: Price[];
  deletedAt: string | null;
  createdAt: string;
}

export interface OrderLine {
  id: string;
  description: string;
  quantity: number;
  fulfilled: number;
  total: Money;
}

export interface Order {
  id: string;
  number: string;
  contactId: string | null;
  status: 'unpaid' | 'paid' | 'partly-refunded' | 'refunded';
  fulfilment: 'unfulfilled' | 'partial' | 'fulfilled';
  lines: OrderLine[];
  total: Money;
  source: string | null;
  createdAt: string;
}

export type SubscriptionStatus = 'active' | 'paused' | 'past-due' | 'cancelled' | 'moving';

export interface Subscription {
  id: string;
  contactId: string;
  priceId: string;
  quantity: number;
  status: SubscriptionStatus;
  currentPeriodEnd: string;
  cancelAtPeriodEnd: boolean;
  resumesOn: string | null;
  paymentAccountId: string;
  paymentMethodId: string | null;
  couponCode: string | null;
  scheduledChange: { priceId: string; quantity: number; at: string } | null;
  createdAt: string;
}

export interface SubscriptionListed extends Subscription {
  provider: string | null;
  source: 'checkout' | 'move' | 'manual';
  productId: string | null;
  productName: string | null;
  unitAmount: Money | null;
  recurring: { interval: 'day' | 'week' | 'month' | 'year'; every: number } | null;
}

export interface Transaction {
  id: string;
  kind: 'payment' | 'refund' | 'payout';
  amount: Money;
  method: string;
  status: 'processing' | 'succeeded' | 'failed' | 'pending';
  paymentAccountId: string | null;
  contactId: string | null;
  invoiceId: string | null;
  orderId: string | null;
  subscriptionId: string | null;
  at: string;
  provider: string | null;
  source: TransactionSource;
  refunded: Money | null;
  refundable: Money | null;
  dispute: { status: 'created' | 'won' | 'lost'; amount: Money } | null;
}

export type TransactionSource = 'invoice' | 'payment-link' | 'checkout' | 'subscription' | 'import' | 'direct' | 'account-sale' | 'payout';

export interface ListSort {
  field: string;
  direction: 'asc' | 'desc';
}

export interface ListInput {
  cursor?: string;
  limit?: number;
  from?: string;
  to?: string;
  query?: string;
  sort?: ListSort[];
}

export interface Provider {
  id: string;
  title: string;
  methods: string[];
  needsCountry: boolean;
  countries: string[] | null;
  servesCountry: boolean | null;
}

export interface Coupon {
  id: string;
  code: string;
  name: string | null;
  percentOffBps: number | null;
  amountOff: Money | null;
  productIds: string[];
  startsAt: string | null;
  endsAt: string | null;
  maxRedemptions: number | null;
  perCustomer: number | null;
  duration: 'once' | 'repeating' | 'forever';
  cycles: number | null;
  redemptions: number;
  active: boolean;
  createdAt: string;
}

export interface PaymentLink {
  name: string | null;
  id: string;
  url: string;
  active: boolean;
  items: { priceId: string; quantity: number; adjustable: { min: number; max: number } | null }[];
  paymentAccountId: string | null;
  createdAt: string;
}

export interface GiftCard {
  id: string;
  last4: string;
  initial: Money;
  balance: Money;
  contactId: string | null;
}

export interface IssuedGiftCard {
  id: string;
  code: string;
  initial: Money;
  balance: Money;
}

export interface ScheduleLine {
  priceId?: string;
  description?: string;
  quantity: number;
  unitAmount?: Money;
}

export interface InvoiceSchedule {
  id: string;
  name: string | null;
  contactId: string;
  interval: 'week' | 'month' | 'year';
  every: number;
  startsOn: string;
  timeZone: string;
  count: number | null;
  endsOn: string | null;
  lines: ScheduleLine[];
  upcoming: string[];
  nextIssueOn?: string | null;
  issuedInvoiceIds: string[];
  autoCharge: boolean;
  paymentMethodId: string | null;
  channels: ('email' | 'sms')[];
  lastIssuedOn?: string | null;
}

export interface TaxRate {
  id: string;
  label: string;
  rateBps: number;
  region: { country: string; city: string | null; region: string | null } | null;
  productIds: string[];
}

export interface ShippingRate {
  id: string;
  label: string;
  countries: string[];
  kind: 'flat' | 'weight' | 'total' | 'pickup';
  amount: Money | null;
  freeAbove: Money | null;
  active: boolean;
}

export interface PaymentSettings {
  pricesIncludeTax: boolean;
  automaticTax: boolean;
  taxRates: TaxRate[];
  reminderDays: number[];
  lateFee: { amount: Money; afterDays: number } | null;
  retries: { afterDays: number[]; thenCancel: boolean };
  methods: { invoices: PaymentMethod[]; links: PaymentMethod[]; forms: PaymentMethod[] };
  guestCheckout: boolean;
  invoicing: InvoiceSettings;
}

export interface InvoiceSettings {
  business: { name: string | null; logoUrl: string | null; address: string | null; phone: string | null; website: string | null };
  sender: { fromName: string | null; fromEmail: string | null; fromNumber: string | null };
  invoices: { title: string | null; terms: string | null; prefix: string; dueDays: number };
  estimates: { title: string | null; terms: string | null; prefix: string; expiryDays: number | null };
  partialPayments: { allowed: boolean; minimumBps: number | null };
  lateFee: LateFee | null;
  tips: Tips | null;
  receipts: { title: string | null; prefix: string | null; startNumber: number | null; subject: string | null };
}

export const PAYMENT_READS = [
  'payments.invoices.list',
  'payments.invoices.pdf',
  'payments.invoices.schedules.list',
  'payments.estimates.list',
  'payments.estimates.get',
  'payments.orders.list',
  'payments.subscriptions.list',
  'payments.transactions.list',
  'payments.products.list',
  'payments.accounts.list',
  'payments.coupons.list',
  'payments.links.list',
  'payments.gift-cards.list',
  'payments.taxes.list',
  'payments.shipping.list',
  'payments.settings.get',
] as const;

export const TONE: Record<string, 'neutral' | 'accent' | 'danger' | 'warning' | 'success'> = {
  draft: 'neutral',
  sent: 'accent',
  processing: 'warning',
  'partly-paid': 'warning',
  paid: 'success',
  overdue: 'danger',
  void: 'neutral',
  accepted: 'success',
  declined: 'danger',
  expired: 'neutral',
  unpaid: 'warning',
  'partly-refunded': 'warning',
  refunded: 'neutral',
  active: 'success',
  paused: 'neutral',
  'past-due': 'danger',
  cancelled: 'neutral',
  moving: 'warning',
  succeeded: 'success',
  failed: 'danger',
  pending: 'warning',
  ready: 'success',
  onboarding: 'warning',
  disconnected: 'neutral',
  unfulfilled: 'warning',
  partial: 'warning',
  fulfilled: 'success',
  on: 'success',
  off: 'neutral',
};
