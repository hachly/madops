// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { CountryCode, Currency, Id, Instant, LocalDate, Money, PageInput, PostalAddress, TimeZone, page } from './shared-stage3.ts';
import { Filter, Sort, contract, jsonParam, listParam, z } from './shared.ts';

export const FAKE_PROVIDER = 'fake';
export const FAKE_PROVIDER_SECRET = 'whsec_fake_provider_for_tests_only';

export const FakeEventType = z.enum([
  'account.updated',
  'payment.succeeded',
  'payment.failed',
  'refund.succeeded',
  'refund.failed',
  'dispute.created',
  'dispute.won',
  'dispute.lost',
  'subscription.updated',
  'subscription.renewed',
]);

export const PaymentAccountStatus = z.enum(['onboarding', 'ready', 'disconnected']);

export const PaymentAccount = z.object({
  id: Id,
  provider: z.string(),
  providerAccountId: z.string(),
  subAccountId: Id.nullable(),
  status: PaymentAccountStatus,
  canTakePayments: z.boolean(),
  requirements: z.array(z.string()),
  lossesCarriedBy: z.enum(['provider', 'platform']).nullable(),
  isDefault: z.boolean(),
  createdAt: Instant,
});

export const AccountsConnect = contract({
  name: 'payments.accounts.connect',
  input: z.object({ provider: z.string().min(1), label: z.string().trim().min(1).optional() }),
  output: z.object({ account: PaymentAccount, onboardingUrl: z.url() }),
  errors: {
    forbidden: 'no manage-settings in Payments',
    approval_required: 'an internal agent: connecting a Payment account is a payment setting',
    invalid_input:
      'fields[].path "provider": no such provider (the message lists the providers on offer), or one that opens no accounts for businesses in the Sub-account\'s country (Stripe in Georgia: the message says what the business can do instead); "country": the same of a country given',
  },
});

export const AccountsList = contract({
  name: 'payments.accounts.list',
  input: z.object({}),
  output: z.object({ accounts: z.array(PaymentAccount) }),
  errors: {},
});

export const AccountsSetDefault = contract({
  name: 'payments.accounts.set-default',
  input: z.object({ id: Id }),
  output: PaymentAccount,
  errors: {
    forbidden: 'no manage-settings in Payments',
    approval_required: 'an internal agent: a payment setting',
    invalid_input: 'fields[].path "id": the account cannot take payments yet (the message says so)',
    not_found: 'another Sub-account\'s or Account\'s Payment account',
  },
});

export const AccountsDisconnect = contract({
  name: 'payments.accounts.disconnect',
  input: z.object({ id: Id }),
  output: PaymentAccount,
  errors: {
    forbidden: 'no manage-settings in Payments',
    approval_required: 'an internal agent: a payment setting',
    invalid_input: 'fields[].path "id": running subscriptions use it (the message gives their number and says to move or end them first)',
  },
});

export const EventsReceive = contract({
  name: 'payments.events.receive',
  input: z.object({
    provider: z.string().min(1),
    paymentAccountId: z.union([Id, z.literal('platform')]),
    payload: z.string().min(2),
    signature: z.string().min(1),
  }),
  output: z.object({
    eventId: z.string(),
    type: z.string(),
    applied: z.boolean(),
  }),
  errors: {
    unauthenticated: 'a missing or bad signature, or any caller that is not the provider (an App or a User posting a made-up event); nothing changes and an internal alert is raised',
    invalid_input: 'fields[].path "payload": not JSON of the provider\'s event shape',
    not_found: 'no Payment account with that id for the provider',
  },
});

export const FAKE_CARD = 'tok_fake_visa';
export const FAKE_CARD_DECLINED = 'tok_fake_declined';
export const FAKE_CARD_CHECK_FAILS = 'tok_fake_3ds_fails';
export const FAKE_CARD_EXPIRED = 'tok_fake_expired';
export const FAKE_PROVIDER_B = 'fake-b';

export const Bps = z.number().int();

export const Recurring = z.object({ interval: z.enum(['day', 'week', 'month', 'year']), every: z.number().int().min(1).default(1) });

export const Price = z.object({
  id: Id,
  amount: Money,
  recurring: Recurring.nullable(),
  active: z.boolean(),
});

export const PriceInput = z.object({
  id: Id.optional(),
  amount: Money,
  recurring: Recurring.optional(),
  active: z.boolean().optional(),
});

export const Variant = z.object({ id: Id, options: z.record(z.string(), z.string()), sku: z.string(), stock: z.number().int().nullable(), price: Money.nullable() });

export const Product = z.object({
  id: Id,
  name: z.string(),
  description: z.string().nullable(),
  prices: z.array(Price),
  options: z.array(z.object({ option: z.string(), values: z.array(z.string()) })),
  variants: z.array(Variant),
  allowBackorders: z.boolean(),
  tags: z.array(z.object({ id: Id, name: z.string() }).loose()),
  fields: z.record(z.string(), z.unknown()),
  deletedAt: Instant.nullable(),
  createdAt: Instant,
});

export const ProductCreate = contract({
  name: 'payments.products.create',
  input: z.object({ name: z.string().trim().min(1), description: z.string().optional(), prices: z.array(PriceInput).min(1), allowBackorders: z.boolean().optional() }),
  output: Product,
  errors: { forbidden: 'no create in Payments', invalid_input: 'fields[].path "prices.<n>.amount": negative, or not a whole minor unit (the message names the price)' },
});

export const ProductUpdate = contract({
  name: 'payments.products.update',
  input: z.object({
    id: Id,
    name: z.string().trim().min(1).optional(),
    description: z.string().nullable().optional(),
    prices: z.array(PriceInput).optional(),
    options: z.array(z.object({ option: z.string().min(1), values: z.array(z.string().min(1)).min(1) })).optional(),
    variants: z
      .array(z.object({ options: z.record(z.string(), z.string()), sku: z.string().optional(), stock: z.number().int().min(0).nullable().optional(), price: Money.optional() }))
      .optional(),
    allowBackorders: z.boolean().optional(),
  }),
  output: Product,
  errors: {
    forbidden: 'no edit in Payments',
    invalid_input: 'fields[].path "prices.<n>.amount": negative; "variants.<n>.options": not one of the product\'s options',
    not_found: 'missing, deleted, or in another Sub-account, exactly as for an id that never existed',
  },
});

export const ProductList = contract({
  name: 'payments.products.list',
  input: PageInput.extend({
    query: z.string().optional(),
    trash: jsonParam(z.boolean()).optional(),
    filter: jsonParam(Filter).optional(),
    sort: listParam(jsonParam(Sort)).optional(),
    smartListId: Id.optional(),
  }),
  output: page('products', Product).extend({ count: z.number().int() }),
  errors: { invalid_input: 'fields[].path "filter": a field products do not have', not_found: 'smartListId: not a smart list of products' },
});

export const ProductGet = contract({
  name: 'payments.products.get',
  input: z.object({ id: Id }),
  output: Product,
  errors: { not_found: 'missing or in another Sub-account' },
});

export const ProductDelete = contract({
  name: 'payments.products.delete',
  input: z.object({ id: Id }),
  output: Product,
  errors: { forbidden: 'no delete in Payments', not_found: 'missing or in another Sub-account' },
});

export const InventoryAdjust = contract({
  name: 'payments.inventory.adjust',
  input: z.object({ variantId: Id, change: z.number().int() }),
  output: Variant,
  errors: { forbidden: 'no edit in Payments', invalid_input: 'fields[].path "change": stock would go below zero (the message says so)' },
});

export const TaxRate = z.object({
  id: Id,
  label: z.string(),
  rateBps: Bps,
  region: z.object({ country: CountryCode, city: z.string().nullable(), region: z.string().nullable() }).nullable(),
  productIds: z.array(Id),
});

export const TaxCreate = contract({
  name: 'payments.taxes.create',
  input: z.object({
    label: z.string().trim().min(1),
    rateBps: Bps,
    region: z.object({ country: CountryCode, city: z.string().optional(), region: z.string().optional() }).optional(),
    productIds: z.array(Id).optional(),
  }),
  output: TaxRate,
  errors: { forbidden: 'no manage-settings in Payments', invalid_input: 'fields[].path "rateBps": below 0 or above 100% (10000); the message names the rate' },
});

export const PaymentMethodKind = z.enum(['card', 'apple-pay', 'google-pay', 'bank-debit', 'bank-transfer', 'pay-later']);

export const Settings = z.object({
  pricesIncludeTax: z.boolean(),
  automaticTax: z.boolean(),
  taxRates: z.array(TaxRate),
  reminderDays: z.array(z.number().int()),
  lateFee: z.object({ amount: Money, afterDays: z.number().int() }).nullable(),
  retries: z.object({ afterDays: z.array(z.number().int()), thenCancel: z.boolean() }),
  methods: z.object({ invoices: z.array(PaymentMethodKind), links: z.array(PaymentMethodKind), forms: z.array(PaymentMethodKind) }),
  guestCheckout: z.boolean(),
});

export const SettingsUpdate = contract({
  name: 'payments.settings.update',
  input: z.object({
    pricesIncludeTax: z.boolean().optional(),
    automaticTax: z.boolean().optional(),
    taxRates: z.array(z.object({ id: Id, rateBps: Bps })).optional(),
    reminderDays: z.array(z.number().int()).optional(),
    lateFee: z.object({ amount: Money, afterDays: z.number().int() }).nullable().optional(),
    retries: z.object({ afterDays: z.array(z.number().int().min(1)), thenCancel: z.boolean() }).optional(),
    methods: z.object({ invoices: z.array(PaymentMethodKind).optional(), links: z.array(PaymentMethodKind).optional(), forms: z.array(PaymentMethodKind).optional() }).optional(),
    guestCheckout: z.boolean().optional(),
  }),
  output: Settings,
  errors: {
    forbidden: 'no manage-settings in Payments',
    approval_required: 'an internal agent changing payment methods or tax (a payment setting)',
    invalid_input: 'fields[].path "lateFee.amount": negative (the message names the fee); "taxRates.<n>.rateBps": above 100%; "methods.<kind>.<n>": the Payment account does not support it',
  },
});

export const Coupon = z.object({
  id: Id,
  code: z.string(),
  percentOffBps: Bps.nullable(),
  amountOff: Money.nullable(),
  productIds: z.array(Id),
  startsAt: Instant.nullable(),
  endsAt: Instant.nullable(),
  maxRedemptions: z.number().int().nullable(),
  perCustomer: z.number().int().nullable(),
  duration: z.enum(['once', 'repeating', 'forever']),
  cycles: z.number().int().nullable(),
  redemptions: z.number().int(),
  active: z.boolean(),
});

export const CouponCreate = contract({
  name: 'payments.coupons.create',
  input: z.object({
    code: z.string().trim().min(1),
    percentOffBps: Bps.optional(),
    amountOff: Money.optional(),
    productIds: z.array(Id).optional(),
    startsAt: Instant.optional(),
    endsAt: Instant.optional(),
    maxRedemptions: z.number().int().min(1).optional(),
    perCustomer: z.number().int().min(1).optional(),
    duration: z.enum(['once', 'repeating', 'forever']).default('once'),
    cycles: z.number().int().min(1).optional(),
  }),
  output: Coupon,
  errors: {
    forbidden: 'no create in Payments',
    invalid_input: 'fields[].path "endsAt": before startsAt (the message names both dates); "code": taken; "percentOffBps": neither or both of percentOffBps and amountOff',
  },
});

export const CouponUpdate = contract({
  name: 'payments.coupons.update',
  input: z.object({ id: Id, active: z.boolean().optional(), endsAt: Instant.nullable().optional(), maxRedemptions: z.number().int().min(1).nullable().optional() }),
  output: Coupon,
  errors: { forbidden: 'no edit in Payments' },
});

export const Payment = z.object({
  id: Id,
  providerPaymentId: z.string().nullable(),
  paymentAccountId: Id.nullable(),
  amount: Money,
  refunded: Money,
  method: z.enum(['card', 'apple-pay', 'google-pay', 'bank-debit', 'bank-transfer', 'pay-later', 'cash', 'check', 'gift-card', 'other']),
  status: z.enum(['processing', 'succeeded', 'failed']),
  note: z.string().nullable(),
  contactId: Id.nullable(),
  invoiceId: Id.nullable(),
  orderId: Id.nullable(),
  subscriptionId: Id.nullable(),
  imported: z.boolean(),
  createdAt: Instant,
});

export const InvoiceLine = z.object({
  id: Id,
  kind: z.enum(['item', 'late-fee']),
  productId: Id.nullable(),
  priceId: Id.nullable(),
  description: z.string(),
  quantity: z.number().int(),
  unitAmount: Money,
  discount: Money.nullable(),
  taxRateBps: Bps,
  tax: Money,
  total: Money,
  optional: z.boolean(),
});

export const InvoiceStatus = z.enum(['draft', 'sent', 'processing', 'partly-paid', 'paid', 'refunded', 'partly-refunded', 'overdue', 'void']);

export const Invoice = z.object({
  id: Id,
  number: z.string(),
  contactId: Id,
  companyId: Id.nullable(),
  opportunityId: Id.nullable(),
  status: InvoiceStatus,
  currency: Currency,
  lines: z.array(InvoiceLine),
  subtotal: Money,
  tax: Money,
  total: Money,
  amountPaid: Money,
  amountRefunded: Money,
  amountDue: Money,
  issuedOn: LocalDate,
  dueOn: LocalDate,
  allowPartial: z.boolean(),
  methods: z.array(PaymentMethodKind),
  paymentAccountId: Id.nullable(),
  payUrl: z.string(),
  sentAt: Instant.nullable(),
  voidedAt: Instant.nullable(),
});

export const LineInput = z.object({
  priceId: Id.optional(),
  variantId: Id.optional(),
  description: z.string().optional(),
  quantity: z.number().int().min(1).default(1),
  unitAmount: Money.optional(),
  taxRateId: Id.optional(),
  optional: z.boolean().optional(),
});

export const InvoiceCreate = contract({
  name: 'payments.invoices.create',
  input: z.object({
    contactId: Id,
    lines: z.array(LineInput),
    issuedOn: LocalDate.optional(),
    dueOn: LocalDate.optional(),
    allowPartial: z.boolean().optional(),
    companyId: Id.optional(),
    opportunityId: Id.optional(),
    terms: z.string().optional(),
    methods: z.array(PaymentMethodKind).optional(),
  }),
  output: Invoice,
  errors: {
    forbidden: 'no create in Payments',
    invalid_input:
      'fields[].path "lines": none (the message says an invoice needs at least one line); "lines.<n>.unitAmount": a catalogue line\'s own amount in another currency than its price\'s; "dueOn": before issuedOn (the message names the due date); "methods.<n>": the Payment account does not support it',
    not_found: 'the Contact, Company or Opportunity is missing or hidden',
  },
});

export const InvoiceUpdate = contract({
  name: 'payments.invoices.update',
  input: z.object({
    id: Id,
    lines: z.array(LineInput.extend({ id: Id.optional() })).optional(),
    dueOn: LocalDate.optional(),
    allowPartial: z.boolean().optional(),
    methods: z.array(PaymentMethodKind).optional(),
  }),
  output: Invoice,
  errors: {
    forbidden: 'no edit in Payments',
    invalid_input:
      'fields[].path "id": not a draft (the message says to void or refund); "methods.<n>": the Payment account does not support it (the message says so); "dueOn": before the issue date',
  },
});

export const InvoicePdf = contract({
  name: 'payments.invoices.pdf',
  input: z.object({ id: Id }),
  output: z.object({ invoice: Invoice, pages: z.number().int().min(1), pdfBase64: z.string() }),
  errors: { not_found: 'missing, or in another Sub-account, exactly as for an id that never existed' },
});

export const SendResult = z.object({ channel: z.enum(['email', 'sms']), sent: z.boolean(), reason: z.string().nullable() });

export const InvoiceSend = contract({
  name: 'payments.invoices.send',
  input: z.object({ ids: z.array(Id).min(1), channels: z.array(z.enum(['email', 'sms'])).min(1) }),
  output: z.object({ invoices: z.array(z.object({ invoice: Invoice, results: z.array(SendResult) })) }),
  errors: {
    forbidden: 'no send in Payments',
    approval_required: 'an internal agent sending to many Contacts (a bulk send); the request names the recipients and totals',
    invalid_input: 'fields[].path "channels": the Contact has no phone for SMS, or no email (the message says so); nothing is sent',
  },
});

export const InvoicePay = contract({
  name: 'payments.invoices.pay',
  input: z.object({
    token: z.string().optional(),
    id: Id.optional(),
    amount: Money.optional(),
    method: PaymentMethodKind.default('card'),
    card: z.string().optional(),
    paymentMethodId: Id.optional(),
  }),
  output: z.object({ invoice: Invoice, payment: Payment }),
  errors: {
    invalid_input:
      'fields[].path "card": declined (the message gives the provider\'s reason; no payment is recorded); "token": the invoice is void (the message says so) or already paid; "amount": more than is due, or a part payment the invoice does not allow; "method": not offered on this invoice',
    approval_required: 'an internal agent charging a saved method above its Grant\'s money cap',
    not_found: 'no invoice for that token',
  },
});

export const InvoiceRecordPayment = contract({
  name: 'payments.invoices.record-payment',
  input: z.object({ id: Id, amount: Money, method: z.enum(['cash', 'check', 'bank-transfer', 'other']), note: z.string().optional() }),
  output: z.object({ invoice: Invoice, payment: Payment }),
  errors: { forbidden: 'no edit in Payments', invalid_input: 'fields[].path "amount": more than is due' },
});

export const InvoiceVoid = contract({
  name: 'payments.invoices.void',
  input: z.object({ id: Id }),
  output: Invoice,
  errors: { forbidden: 'no delete in Payments', invalid_input: 'fields[].path "id": paid or partly paid (the message says to refund the payment instead)' },
});

export const InvoiceSchedule = z.object({
  id: Id,
  contactId: Id,
  interval: z.enum(['week', 'month', 'year']),
  every: z.number().int(),
  startsOn: LocalDate,
  timeZone: TimeZone,
  count: z.number().int().nullable(),
  endsOn: LocalDate.nullable(),
  lines: z.array(LineInput),
  upcoming: z.array(LocalDate),
  issuedInvoiceIds: z.array(Id),
  autoCharge: z.boolean(),
});

export const ScheduleCreate = contract({
  name: 'payments.invoices.schedules.create',
  input: z.object({
    contactId: Id,
    lines: z.array(LineInput).min(1),
    interval: z.enum(['week', 'month', 'year']),
    every: z.number().int().min(1).default(1),
    startsOn: LocalDate,
    timeZone: TimeZone,
    count: z.number().int().min(1).optional(),
    endsOn: LocalDate.optional(),
    channels: z.array(z.enum(['email', 'sms'])).min(1).default(['email']),
    paymentMethodId: Id.optional(),
  }),
  output: InvoiceSchedule,
  errors: { forbidden: 'no create in Payments', invalid_input: 'fields[].path "endsOn": before startsOn; "paymentMethodId": no agreement to automatic payment' },
});

export const ScheduleUpdate = contract({
  name: 'payments.invoices.schedules.update',
  input: z.object({ id: Id, lines: z.array(LineInput).min(1).optional(), count: z.number().int().min(1).nullable().optional(), endsOn: LocalDate.nullable().optional(), paymentMethodId: Id.nullable().optional() }),
  output: InvoiceSchedule,
  errors: { forbidden: 'no edit in Payments' },
});

export const Estimate = z.object({
  id: Id,
  number: z.string(),
  status: z.enum(['draft', 'sent', 'accepted', 'declined', 'expired']),
  lines: z.array(InvoiceLine),
  total: Money,
  expiresOn: LocalDate,
  convertToInvoice: z.boolean(),
  recipients: z.array(z.object({ contactId: Id, url: z.string().nullable() })),
  answeredBy: Id.nullable(),
  declineReason: z.string().nullable(),
  invoiceId: Id.nullable(),
});

export const EstimateCreate = contract({
  name: 'payments.estimates.create',
  input: z.object({ contactIds: z.array(Id).min(1), lines: z.array(LineInput).min(1), expiresOn: LocalDate, convertToInvoice: z.boolean().default(false) }),
  output: Estimate,
  errors: { forbidden: 'no create in Payments', invalid_input: 'fields[].path "lines": none; "expiresOn": in the past' },
});

export const EstimateSend = contract({
  name: 'payments.estimates.send',
  input: z.object({ id: Id, channels: z.array(z.enum(['email', 'sms'])).min(1).default(['email']) }),
  output: z.object({ estimate: Estimate, results: z.array(SendResult.extend({ contactId: Id })) }),
  errors: { forbidden: 'no send in Payments', approval_required: 'an internal agent sending to many', invalid_input: 'fields[].path "channels": a recipient has no address for the channel' },
});

export const EstimateRespond = contract({
  name: 'payments.estimates.respond',
  input: z.object({ token: z.string(), decision: z.enum(['accept', 'decline']), optionalLineIds: z.array(Id).optional(), reason: z.string().optional() }),
  output: Estimate,
  errors: { invalid_input: 'fields[].path "token": expired (the message says so), or already accepted or declined (the message says which)', not_found: 'no estimate for that token' },
});

export const PaymentLinkSend = contract({
  name: 'payments.payment-link.send',
  input: z.object({ contactId: Id, items: z.array(z.object({ priceId: Id, quantity: z.number().int().min(1).default(1) })).optional(), amount: Money.optional(), description: z.string().optional() }),
  output: z.object({ invoice: Invoice, sent: z.boolean(), reason: z.string().nullable() }),
  errors: {
    forbidden: 'no send in Payments; a Live AI agent asking for an amount or a price other than the catalogue\'s',
    invalid_input: 'fields[].path "contactId": the Contact has no phone (the message says so); nothing is sent and no invoice is made',
  },
});

export const PaymentLink = z.object({
  id: Id,
  url: z.string(),
  active: z.boolean(),
  items: z.array(z.object({ priceId: Id, quantity: z.number().int(), adjustable: z.object({ min: z.number().int(), max: z.number().int() }).nullable() })),
  paymentAccountId: Id.nullable(),
});

const LinkItem = z.object({ priceId: Id, quantity: z.number().int().min(1).default(1), adjustable: z.object({ min: z.number().int().min(1), max: z.number().int().min(1) }).optional() });

export const LinkCreate = contract({
  name: 'payments.links.create',
  input: z.object({ items: z.array(LinkItem).min(1), paymentAccountId: Id.optional() }),
  output: PaymentLink,
  errors: { forbidden: 'no create in Payments', not_found: 'a price is missing, deleted or in another Sub-account' },
});

export const LinkUpdate = contract({
  name: 'payments.links.update',
  input: z.object({ id: Id, active: z.boolean().optional(), items: z.array(LinkItem).min(1).optional() }),
  output: PaymentLink,
  errors: { forbidden: 'no edit in Payments' },
});

export const ShippingRate = z.object({
  id: Id,
  label: z.string(),
  countries: z.array(CountryCode),
  kind: z.enum(['flat', 'weight', 'total', 'pickup']),
  amount: Money.nullable(),
  freeAbove: Money.nullable(),
  active: z.boolean(),
});

export const OrderLine = z.object({
  id: Id,
  productId: Id.nullable(),
  priceId: Id.nullable(),
  variantId: Id.nullable(),
  description: z.string(),
  quantity: z.number().int(),
  fulfilled: z.number().int(),
  unitAmount: Money,
  total: Money,
});

export const Order = z.object({
  id: Id,
  number: z.string(),
  contactId: Id.nullable(),
  status: z.enum(['unpaid', 'paid', 'partly-refunded', 'refunded']),
  fulfilment: z.enum(['unfulfilled', 'partial', 'fulfilled']),
  lines: z.array(OrderLine),
  shipping: Money.nullable(),
  pickup: z.boolean(),
  tax: Money,
  discount: Money,
  total: Money,
  couponCode: z.string().nullable(),
  tracking: z.object({ carrier: z.string().nullable(), number: z.string() }).nullable(),
  paymentIds: z.array(Id),
  paymentAccountId: Id.nullable(),
  subscriptionId: Id.nullable(),
  imported: z.boolean(),
  source: z.string().nullable(),
  createdAt: Instant,
});

export const Checkout = z.object({
  id: Id,
  status: z.enum(['open', 'paid', 'failed', 'abandoned', 'recovered']),
  email: z.string().nullable(),
  phone: z.string().nullable(),
  contactId: Id.nullable(),
  lines: z.array(OrderLine),
  subtotal: Money,
  discount: Money,
  shipping: Money.nullable(),
  tax: Money,
  total: Money,
  couponCode: z.string().nullable(),
  shippingOptions: z.array(ShippingRate),
  changes: z.array(z.object({ lineId: Id.nullable(), kind: z.enum(['price', 'sold-out', 'removed']), message: z.string() })),
  orderId: Id.nullable(),
  subscriptionId: Id.nullable(),
  createdAt: Instant,
});

export const Customer = z.object({ email: z.string().optional(), phone: z.string().optional(), firstName: z.string().optional(), lastName: z.string().optional(), address: PostalAddress.optional() });

export const CheckoutCreate = contract({
  name: 'payments.checkouts.create',
  input: z.object({
    linkToken: z.string().optional(),
    cartId: Id.optional(),
    items: z
      .array(
        z.union([
          z.object({ priceId: Id, variantId: Id.optional(), quantity: z.number().int().min(1).default(1) }),
          z.object({
            amount: Money,
            name: z.string().trim().min(1),
            reference: z.object({ kind: z.string().regex(/^[a-z-]+\.[a-z-]+$/), id: Id }),
            quantity: z.number().int().min(1).default(1),
          }),
        ]),
      )
      .optional(),
    customer: Customer.optional(),
    couponCode: z.string().optional(),
    reference: z.object({ kind: z.string().regex(/^[a-z-]+\.[a-z-]+$/), id: Id }).optional(),
    shipping: z.boolean().optional(),
  }),
  output: Checkout,
  errors: {
    invalid_input:
      'fields[].path "linkToken": the link is switched off (the message says it no longer works); "items.<n>.quantity": outside the link\'s limits (the message gives the most); "couponCode": past its limit or end date (the message gives the reason)',
    not_found: 'a price, product or link is missing, deleted or in another Sub-account; a reference names nothing in the Sub-account',
  },
});

export const CheckoutComplete = contract({
  name: 'payments.checkouts.complete',
  input: z.object({
    id: Id,
    card: z.string().optional(),
    giftCardCode: z.string().optional(),
    shippingRateId: Id.optional(),
    pickup: z.boolean().optional(),
    customer: Customer.optional(),
    confirmTotal: Money.optional(),
  }),
  output: z.object({ checkout: Checkout, order: Order.nullable(), payment: Payment.nullable() }),
  errors: {
    invalid_input:
      'fields[].path "card": declined, or the bank\'s extra check failed (the message gives the reason); "confirmTotal": the total changed since (the message gives the new total); "items": a variant sold out (the message names it, and it is removed from the checkout); "shippingRateId": no rate fits the address (the message says it does not ship there); "giftCardCode": not enough left (the message asks for another way to pay)',
  },
});

export const CartUpdate = contract({
  name: 'payments.carts.update',
  input: z.object({ id: Id.optional(), items: z.array(z.object({ priceId: Id, variantId: Id.optional(), quantity: z.number().int().min(1) })) }),
  output: z.object({ id: Id, items: z.array(z.object({ priceId: Id, variantId: Id.nullable(), quantity: z.number().int(), unitAmount: Money })), total: Money }),
  errors: { not_found: 'a price is missing or deleted', invalid_input: 'fields[].path "items": items in two currencies (a cart is checked out as one checkout, in one)' },
});

export const ShippingCreate = contract({
  name: 'payments.shipping.create',
  input: z.object({ label: z.string().min(1), countries: z.array(CountryCode).default([]), kind: z.enum(['flat', 'weight', 'total', 'pickup']), amount: Money.optional(), freeAbove: Money.optional() }),
  output: ShippingRate,
  errors: { forbidden: 'no manage-settings in Payments', invalid_input: 'fields[].path "amount": negative, or missing for a flat rate; "freeAbove": in another currency than the amount' },
});

export const ShippingUpdate = contract({
  name: 'payments.shipping.update',
  input: z.object({ id: Id, amount: Money.optional(), freeAbove: Money.nullable().optional(), active: z.boolean().optional() }),
  output: ShippingRate,
  errors: { forbidden: 'no manage-settings in Payments', invalid_input: 'fields[].path "amount" or "freeAbove": in another currency than the rate\'s' },
});

export const CheckoutList = contract({
  name: 'payments.checkouts.list',
  input: PageInput.extend({ status: z.enum(['open', 'paid', 'failed', 'abandoned', 'recovered']).optional(), filter: jsonParam(Filter).optional() }),
  output: page('checkouts', Checkout),
  errors: { forbidden: 'no view in Payments', invalid_input: 'fields[].path under "filter": an unknown field (the message names it)' },
});

export const ExportJob = z.object({ id: Id, status: z.enum(['queued', 'running', 'finished']), count: z.number().int(), fileId: Id.nullable() });

export const CheckoutExport = contract({
  name: 'payments.checkouts.export',
  input: z.object({ status: z.enum(['abandoned', 'recovered', 'paid']).default('abandoned') }),
  output: ExportJob,
  errors: { forbidden: 'no export in Payments', approval_required: 'an internal agent: every bulk export' },
});

export const OrderList = contract({
  name: 'payments.orders.list',
  input: PageInput.extend({ ids: listParam(Id).optional(), contactId: Id.optional(), from: LocalDate.optional(), to: LocalDate.optional() }),
  output: page('orders', Order),
  errors: { invalid_input: 'fields[].path "to": before "from"' },
});

export const OrderFulfil = contract({
  name: 'payments.orders.fulfil',
  input: z.object({
    id: Id,
    lines: z.array(z.object({ lineId: Id, quantity: z.number().int().min(1) })).min(1),
    tracking: z.object({ carrier: z.string().optional(), number: z.string().min(1) }).optional(),
    notify: z.boolean().default(false),
  }),
  output: Order,
  errors: {
    forbidden: 'no edit in Payments',
    invalid_input: 'fields[].path "lines.<n>.quantity": more than was ordered (the message gives how many were ordered)',
    not_found: 'missing or in another Sub-account',
  },
});

export const OrderExport = contract({
  name: 'payments.orders.export',
  input: z.object({ from: LocalDate.optional(), to: LocalDate.optional() }),
  output: ExportJob,
  errors: { forbidden: 'no export in Payments', approval_required: 'an internal agent: every bulk export' },
});

export const Transaction = z.object({
  id: Id,
  kind: z.enum(['payment', 'refund', 'payout']),
  amount: Money,
  method: z.string(),
  status: z.enum(['processing', 'succeeded', 'failed', 'pending']),
  paymentAccountId: Id.nullable(),
  contactId: Id.nullable(),
  companyId: Id.nullable(),
  opportunityId: Id.nullable(),
  invoiceId: Id.nullable(),
  orderId: Id.nullable(),
  subscriptionId: Id.nullable(),
  reference: z.object({ module: z.string(), id: Id }).nullable(),
  at: Instant,
});

export const TransactionList = contract({
  name: 'payments.transactions.list',
  input: PageInput.extend({ from: LocalDate.optional(), to: LocalDate.optional(), contactId: Id.optional(), kind: z.enum(['payment', 'refund', 'payout']).optional() }),
  output: page('transactions', Transaction),
  errors: { forbidden: 'no view in Payments', invalid_input: 'fields[].path "to": before "from" (the message says the range ends before it starts)' },
});

export const TransactionExport = contract({
  name: 'payments.transactions.export',
  input: z.object({ from: LocalDate.optional(), to: LocalDate.optional() }),
  output: ExportJob,
  errors: { forbidden: 'no export in Payments', approval_required: 'an internal agent: every bulk export' },
});

export const Subscription = z.object({
  id: Id,
  contactId: Id,
  priceId: Id,
  quantity: z.number().int(),
  status: z.enum(['active', 'paused', 'past-due', 'cancelled', 'moving']),
  paymentAccountId: Id,
  paymentMethodId: Id.nullable(),
  currentPeriodEnd: Instant,
  cancelAtPeriodEnd: z.boolean(),
  resumesOn: LocalDate.nullable(),
  couponCode: z.string().nullable(),
  movedToId: Id.nullable(),
});

export const SubscriptionCreate = contract({
  name: 'payments.subscriptions.create',
  input: z.object({ contactId: Id, priceId: Id, quantity: z.number().int().min(1).default(1), paymentMethodId: Id, couponCode: z.string().optional() }),
  output: z.object({ subscription: Subscription, payment: Payment.nullable() }),
  errors: { forbidden: 'no edit in Payments', invalid_input: 'fields[].path "priceId": not a recurring price; "paymentMethodId": not this Contact\'s saved card' },
});

export const SubscriptionUpdate = contract({
  name: 'payments.subscriptions.update',
  input: z.object({ id: Id, priceId: Id.optional(), quantity: z.number().int().min(1).optional(), couponCode: z.string().nullable().optional() }),
  output: z.object({ subscription: Subscription, proration: Invoice.nullable() }),
  errors: { forbidden: 'no edit in Payments', invalid_input: 'fields[].path "id": cancelled' },
});

export const SubscriptionPause = contract({
  name: 'payments.subscriptions.pause',
  input: z.object({ id: Id, action: z.enum(['pause', 'resume']), resumesOn: LocalDate.optional() }),
  output: Subscription,
  errors: { forbidden: 'no edit in Payments', invalid_input: 'fields[].path "id": cancelled (the message says to start a new subscription)', not_found: 'missing or in another Sub-account' },
});

export const SubscriptionCancel = contract({
  name: 'payments.subscriptions.cancel',
  input: z.object({ id: Id, at: z.enum(['now', 'period-end']).default('period-end') }),
  output: Subscription,
  errors: {
    forbidden: 'no edit in Payments',
    not_found: 'missing or in another Sub-account',
    invalid_input: 'activity-log.undo of a cancel now, or of one whose period has ended: fields[].path "entryId", the message says why',
  },
});

export const SubscriptionCancelNow = contract({
  name: 'payments.subscriptions.cancel-now',
  input: z.object({ id: Id }),
  output: Subscription,
  errors: { not_found: 'any call of its own, outside payments.subscriptions.cancel' },
});

export const SubscriptionMove = contract({
  name: 'payments.subscriptions.move',
  input: z.object({ id: Id, toPaymentAccountId: Id }),
  output: z.object({ subscription: Subscription, cardUrl: z.string() }),
  errors: {
    forbidden: 'no manage-settings in Payments',
    approval_required: 'an internal agent: a payment setting',
    invalid_input: 'fields[].path "toPaymentAccountId": cannot take payments, or the same account',
  },
});

export const SubscriptionRetry = contract({
  name: 'payments.subscriptions.retry',
  input: z.object({ id: Id }),
  output: z.object({ subscription: Subscription, payment: Payment.nullable() }),
  errors: { forbidden: 'no edit in Payments', invalid_input: 'fields[].path "id": not past due, or a retry is already running (the message says so)' },
});

export const Refund = z.object({
  id: Id,
  paymentId: Id,
  amount: Money,
  status: z.enum(['pending', 'succeeded', 'failed']),
  paymentAccountId: Id.nullable(),
  reason: z.string().nullable(),
  failure: z.string().nullable(),
});

export const RefundCreate = contract({
  name: 'payments.refunds.create',
  input: z.object({ paymentId: Id, amount: Money.optional(), reason: z.string().optional() }),
  output: z.object({ refund: Refund, payment: Payment }),
  errors: {
    forbidden: 'no refund in Payments; a Live AI agent',
    approval_required: 'an internal agent above its Grant\'s money cap',
    invalid_input: 'fields[].path "amount": more than is left to refund (the message gives what is left)',
    not_found: 'missing or in another Sub-account',
  },
});

export const SavedCard = z.object({
  id: Id,
  contactId: Id,
  brand: z.string(),
  last4: z.string().regex(/^\d{4}$/),
  expMonth: z.number().int(),
  expYear: z.number().int(),
  paymentAccountId: Id,
  agreement: z.object({ text: z.string(), at: Instant }),
  removedAt: Instant.nullable(),
});

export const CardSave = contract({
  name: 'payments.cards.save',
  input: z.object({ contactId: Id, card: z.string().min(1), agreement: z.string().min(1) }),
  output: SavedCard,
  errors: { invalid_input: 'fields[].path "card": refused by the provider (the message gives its reason)', not_found: 'the Contact is missing or hidden' },
});

export const CardCharge = contract({
  name: 'payments.cards.charge',
  input: z.object({ paymentMethodId: Id, amount: Money, description: z.string().min(1).optional() }),
  output: Payment,
  errors: {
    forbidden: 'no edit in Payments',
    approval_required: 'an internal agent above its Grant\'s money cap',
    invalid_input: 'fields[].path "paymentMethodId": the provider refused (the message gives its reason, such as an expired card), or the card was removed',
  },
});

export const CardRemove = contract({
  name: 'payments.cards.remove',
  input: z.object({ id: Id }),
  output: SavedCard,
  errors: { forbidden: 'no edit in Payments' },
});

export const GiftCard = z.object({ id: Id, code: z.string(), initial: Money, balance: Money, contactId: Id.nullable() });

export const GiftCardIssue = contract({
  name: 'payments.gift-cards.issue',
  input: z.object({ amount: Money, contactId: Id.optional(), email: z.string().optional() }),
  output: GiftCard,
  errors: { forbidden: 'no create in Payments', invalid_input: 'fields[].path "amount": not above zero' },
});

export const GiftCardRedeem = contract({
  name: 'payments.gift-cards.redeem',
  input: z.object({ code: z.string(), amount: Money, orderId: Id.optional() }),
  output: GiftCard,
  errors: { forbidden: 'no edit in Payments', invalid_input: 'fields[].path "amount": more than is left (the message gives the balance)', not_found: 'no gift card with that code' },
});

const DocumentRole = z.enum(['signer', 'approver', 'viewer']);
export const DocumentPayment = z.enum(['none', 'on-sign', 'invoice-after']);
const PrintBody = z.object({ format: z.number().int(), kind: z.literal('print'), body: z.array(z.unknown()) });

export const DocumentTemplate = z.object({
  id: Id,
  title: z.string(),
  version: z.number().int(),
  body: z.unknown(),
  fields: z.array(z.string()),
  items: z.array(LineInput),
  payment: DocumentPayment,
  projectId: Id,
});

export const DocumentTemplateCreate = contract({
  name: 'payments.documents.templates.create',
  input: z.object({ title: z.string().trim().min(1), body: PrintBody, items: z.array(LineInput).optional(), payment: DocumentPayment.optional() }),
  output: DocumentTemplate,
  errors: { forbidden: 'no manage-settings in Payments', invalid_input: 'fields[].path "body": names a field that does not exist (the message names it); "items": payment asked with nothing to sell' },
});

export const DocumentTemplateUpdate = contract({
  name: 'payments.documents.templates.update',
  input: z.object({ id: Id, title: z.string().optional(), body: PrintBody.optional(), items: z.array(LineInput).optional(), payment: DocumentPayment.optional() }),
  output: DocumentTemplate,
  errors: { forbidden: 'no manage-settings in Payments', invalid_input: 'fields[].path "body": names a field that does not exist (the message names it)' },
});

export const DocumentTemplateGet = contract({ name: 'payments.documents.templates.get', input: z.object({ id: Id }), output: DocumentTemplate, errors: {} });

export const DocumentTemplateVersions = contract({
  name: 'payments.documents.template-versions.list',
  input: z.object({ templateId: Id }),
  output: z.object({
    versions: z.array(z.object({ version: z.number().int(), title: z.string(), projectVersion: z.number().int(), payment: DocumentPayment, savedAt: z.string(), savedBy: z.object({ kind: z.string(), id: z.string() }) })),
  }),
  errors: {},
});

export const DocumentTemplatePreview = contract({
  name: 'payments.documents.templates.preview',
  input: z.object({ id: Id, version: z.number().int().optional(), contactId: Id.optional(), recordId: Id.optional() }),
  output: z.object({ pdfBase64: z.string(), pages: z.number().int(), fields: z.array(z.object({ path: z.string(), label: z.string(), value: z.string() })) }),
  errors: {},
});

export const Signer = z.object({
  contactId: Id,
  role: DocumentRole,
  order: z.number().int().nullable(),
  url: z.string().nullable(),
  status: z.enum(['waiting', 'sent', 'viewed', 'signed', 'declined']),
  declineReason: z.string().nullable(),
});

export const Document = z.object({
  id: Id,
  title: z.string(),
  templateId: Id,
  templateVersion: z.number().int(),
  recordId: Id.nullable(),
  status: z.enum(['draft', 'sent', 'completed', 'declined', 'withdrawn', 'expired', 'awaiting-payment']),
  recipients: z.array(Signer),
  expiresOn: LocalDate.nullable(),
  payment: DocumentPayment,
  invoiceId: Id.nullable(),
  shownSha256: z.string().nullable(),
  sha256: z.string().nullable(),
  history: z.array(z.object({ contactId: Id.nullable(), action: z.string(), at: z.string(), device: z.string().nullable(), seenSha256: z.string().nullable() })),
});

export const DocumentCreate = contract({
  name: 'payments.documents.create',
  input: z.object({
    templateId: Id,
    recordId: Id.optional(),
    recipients: z.array(z.object({ contactId: Id, role: DocumentRole.optional(), order: z.number().int().optional() })).min(1).optional(),
    contactId: Id.optional(),
    expiresOn: LocalDate.optional(),
  }),
  output: Document,
  errors: { forbidden: 'no create in Payments', invalid_input: 'fields[].path "expiresOn": already past; "recipients": none, or no signer' },
});

export const DocumentSend = contract({
  name: 'payments.documents.send',
  input: z.object({ ids: z.array(Id).min(1), channels: z.array(z.enum(['email', 'sms'])).min(1) }),
  output: z.object({ documents: z.array(Document) }),
  errors: {
    forbidden: 'no send in Payments, and no create when sending would make an invoice',
    approval_required: 'an internal agent sending to more than 20 recipients',
    invalid_input: 'fields[].path "channels": a recipient has no phone or email (the message names them); "ids.<n>": withdrawn, declined, completed or expired',
  },
});

export const DocumentWithdraw = contract({
  name: 'payments.documents.withdraw',
  input: z.object({ id: Id, reason: z.string().max(2000).optional(), notify: z.boolean().optional() }),
  output: Document,
  errors: { invalid_input: 'fields[].path "id": completed or declined already, or a payment was taken for it' },
});

export const DocumentGet = contract({ name: 'payments.documents.get', input: z.object({ id: Id }), output: Document, errors: { not_found: 'missing, or a recipient the caller may not see' } });

export const DocumentPdf = contract({
  name: 'payments.documents.pdf',
  input: z.object({ id: Id }),
  output: z.object({ pdfBase64: z.string(), sha256: z.string(), signed: z.boolean() }),
  errors: {},
});

const You = z.object({ contactId: Id, role: DocumentRole, status: Signer.shape.status, yourTurn: z.boolean() });

export const DocumentOpen = contract({
  name: 'payments.documents.open',
  input: z.object({ token: z.string() }),
  output: z.object({ document: Document, you: You, closed: z.string().nullable(), pdfBase64: z.string().nullable(), pdfSha256: z.string().nullable(), payUrl: z.string().nullable() }),
  errors: { not_found: 'no recipient holds that link' },
});

const SignResult = Document.extend({
  you: You,
  payUrl: z.string().nullable(),
  payment: z.object({ paid: z.boolean(), reason: z.string().nullable(), payment: Payment.nullable() }).nullable(),
});

export const DocumentSign = contract({
  name: 'payments.documents.sign',
  input: z.object({ token: z.string(), signature: z.object({ kind: z.enum(['drawn', 'typed']), value: z.string() }), card: z.string().optional() }),
  output: SignResult,
  errors: {
    invalid_input: 'fields[].path "token": not this signer\'s turn, expired, withdrawn or declined (the message says which); a declined card keeps the signature and answers paid false',
    forbidden: 'any principal but the signer on their own link',
  },
});

export const DocumentDecline = contract({
  name: 'payments.documents.decline',
  input: z.object({ token: z.string(), reason: z.string().min(1) }),
  output: SignResult,
  errors: { invalid_input: 'fields[].path "token": already signed or declined' },
});

export const PAYMENTS_CONTRACTS = [
  AccountsConnect, AccountsList, AccountsSetDefault, AccountsDisconnect, EventsReceive,
  ProductCreate, ProductUpdate, ProductList, ProductGet, ProductDelete, InventoryAdjust, TaxCreate, SettingsUpdate, CouponCreate, CouponUpdate,
  InvoiceCreate, InvoiceUpdate, InvoicePdf, InvoiceSend, InvoicePay, InvoiceRecordPayment, InvoiceVoid, ScheduleCreate, ScheduleUpdate,
  EstimateCreate, EstimateSend, EstimateRespond, PaymentLinkSend, LinkCreate, LinkUpdate, CheckoutCreate, CheckoutComplete, CartUpdate,
  ShippingCreate, ShippingUpdate, CheckoutList, CheckoutExport, OrderList, OrderFulfil, OrderExport, TransactionList, TransactionExport,
  SubscriptionCreate, SubscriptionUpdate, SubscriptionPause, SubscriptionCancel, SubscriptionMove, SubscriptionRetry,
  RefundCreate, CardSave, CardCharge, CardRemove, GiftCardIssue, GiftCardRedeem,
  DocumentTemplateCreate, DocumentTemplateUpdate, DocumentTemplateGet, DocumentTemplateVersions, DocumentTemplatePreview,
  DocumentCreate, DocumentSend, DocumentWithdraw, DocumentGet, DocumentPdf, DocumentOpen, DocumentSign, DocumentDecline,
];

export { Currency, Money, PageInput, page };
