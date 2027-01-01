// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Money } from './parts.tsx';

export interface PlanOffer {
  id: string;
  name: string;
  price: Money;
  launchPrice?: Money | null;
  includedSubAccounts: number | null;
  subAccountLimit: number | null;
  extraMinimum: Money | null;
  trialDays: number;
  ownCarrier?: boolean;
  annualMonths?: number | null;
}

export type BillingInterval = 'month' | 'year';

export interface CardOnFile {
  brand: string;
  last4: string;
  expMonth: number;
  expYear: number;
}

export interface PostalAddress {
  lines: string[];
  city: string;
  region: string | null;
  postalCode: string | null;
  country: string;
}

export interface BillingDetails {
  name: string | null;
  email: string | null;
  address: PostalAddress | null;
  taxId: string | null;
}

export type BillingStatus = 'none' | 'trialing' | 'active' | 'past_due' | 'ended';

export interface Billing {
  enabled: boolean;
  status: BillingStatus;
  suspended: boolean;
  subscriptionId: string | null;
  plan: PlanOffer | null;
  trialEndsAt: string | null;
  trialUsed: boolean;
  currentPeriodStart: string | null;
  currentPeriodEnd: string | null;
  cancelAt: string | null;
  card: CardOnFile | null;
  details: BillingDetails;
  credit: Money;
  openInvoiceId: string | null;
  pastDueSince: string | null;
  suspendsAt: string | null;
  suspendedAt: string | null;
  suggestedPlanId: string | null;
  mustStartPlan?: boolean;
  interval?: BillingInterval;
  nextInterval?: BillingInterval | null;
}

export interface InvoiceLine {
  kind: 'plan' | 'extra' | 'proration' | 'credit' | 'resale';
  description: string;
  amount: Money;
  subAccountId: string | null;
  usage: Money | null;
}

export interface Invoice {
  id: string;
  number: string;
  status: 'open' | 'paid' | 'void';
  periodStart: string;
  periodEnd: string;
  issuedAt: string;
  lines: InvoiceLine[];
  subtotal: Money;
  tax: Money;
  total: Money;
  billedTo: BillingDetails;
  attempts: { at: string; outcome: 'paid' | 'declined'; reason: string | null }[];
  nextAttemptAt: string | null;
  paidAt: string | null;
  paymentId: string | null;
  paidWith: { brand: string; last4: string } | null;
  receiptId: string | null;
}

export interface BankCheck {
  url: string;
}

export const BILLING_READS = ['billing.get', 'billing.keep-active.list', 'billing.estimate.get', 'billing.invoices.list', 'billing.invoices.get', 'billing.active.list', 'needs-attention.list'] as const;

export const onPlan = (b: Pick<Billing, 'status'>) => b.status === 'trialing' || b.status === 'active' || b.status === 'past_due';

export const ownBusinessOnly = (b: Pick<Billing, 'enabled' | 'status' | 'plan'> | undefined): boolean =>
  b !== undefined && b.enabled && onPlan(b) && b.plan?.id === 'free' && b.plan.price.amountMicros === 0 && b.plan.subAccountLimit === 1;
