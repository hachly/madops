// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::{ID, TAG};
use madops_base::shared::money_input::{MoneyInputRules, money_input, money_input_any_currency};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::checkout_theme::{business_logo_schema, checkout_theme_schema, provider_schema};
use crate::manual_methods::offered_manual_method;

pub const EXAMPLE_ID: &str = "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b";

pub fn id() -> Schema {
    ID.clone()
}

pub fn currency() -> Schema {
    z::string().regex("^[A-Z]{3}$", None)
}

pub fn money_schema() -> Schema {
    z::object([("amountMicros", z::big_whole_number()), ("currency", currency())])
}

pub fn money_input_schema() -> Schema {
    money_input(MoneyInputRules { currency: Some(currency()), min: None, max: None })
}

pub fn money_input_ranged(min: Option<i64>, max: Option<i64>) -> Schema {
    money_input(MoneyInputRules { currency: Some(currency()), min, max })
}

pub fn line_money_input() -> Schema {
    money_input_any_currency(MoneyInputRules { currency: Some(currency()), min: None, max: None })
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn local_date() -> Schema {
    z::bounded_local_date()
}

pub fn country_code() -> Schema {
    z::string().regex("^[A-Z]{2}$", None)
}

pub fn time_zone() -> Schema {
    z::string().refine(|v| v.as_str().is_some_and(madops_base::shared::wall_clock::is_named_time_zone), "a named IANA time zone, such as Europe/London")
}

pub fn postal_address() -> Schema {
    z::object([
        ("lines", z::array(z::string()).min(1)),
        ("city", z::string()),
        ("region", z::string().nullable()),
        ("postalCode", z::string().nullable()),
        ("country", country_code()),
    ])
}

pub fn page_input() -> Schema {
    z::object([("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1).max(200).optional())])
}

pub fn page(key: &'static str, item: Schema) -> Schema {
    z::object([(key, z::array(item)), ("cursor", z::string().nullable())])
}

pub fn bps() -> Schema {
    z::whole_number()
}

pub fn payment_method_kind() -> Schema {
    z::enumeration(&["card", "apple-pay", "google-pay", "bank-debit", "bank-transfer", "pay-later"])
}

pub fn channel() -> Schema {
    z::enumeration(&["email", "sms"])
}

pub fn payment_account() -> Schema {
    z::object([
        ("id", id()),
        ("provider", z::string()),
        ("providerAccountId", z::string()),
        ("subAccountId", id().nullable()),
        ("status", z::enumeration(&["onboarding", "ready", "disconnected"])),
        ("canTakePayments", z::boolean()),
        ("requirements", z::array(z::string())),
        ("lossesCarriedBy", z::enumeration(&["provider", "platform"]).nullable()),
        ("isDefault", z::boolean()),
        ("createdAt", instant()),
    ])
}

pub fn recurring() -> Schema {
    z::object([("interval", z::enumeration(&["day", "week", "month", "year"])), ("every", z::whole_number_in(Some(1.0), None).default(json!(1)))])
}

pub fn price() -> Schema {
    z::object([("id", id()), ("amount", money_schema()), ("recurring", recurring().nullable()), ("active", z::boolean())])
}

pub fn price_input() -> Schema {
    z::object([("id", id().optional()), ("amount", money_input_schema()), ("recurring", recurring().optional()), ("active", z::boolean().optional())])
}

pub fn variant() -> Schema {
    z::object([
        ("id", id()),
        ("options", z::record(z::string(), z::string())),
        ("sku", z::string()),
        ("stock", z::number().int().nullable()),
        ("price", money_schema().nullable()),
    ])
}

pub fn product_seo() -> Schema {
    z::object([("title", z::string().nullable()), ("description", z::string().nullable()), ("handle", z::string().nullable())])
}

pub fn product() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("description", z::string().nullable()),
        ("imageUrl", z::string().nullable()),
        ("collection", z::string().nullable()),
        ("taxCode", z::string().nullable()),
        ("seo", product_seo()),
        ("prices", z::array(price())),
        ("options", z::array(z::object([("option", z::string()), ("values", z::array(z::string()))]))),
        ("variants", z::array(variant())),
        ("allowBackorders", z::boolean()),
        ("tags", z::array(TAG.clone())),
        ("fields", z::record(z::string(), z::unknown())),
        ("deletedAt", instant().nullable()),
        ("createdAt", instant()),
    ])
}

pub fn tax_rate() -> Schema {
    z::object([
        ("id", id()),
        ("label", z::string()),
        ("rateBps", bps()),
        ("region", z::object([("country", country_code()), ("city", z::string().nullable()), ("region", z::string().nullable())]).nullable()),
        ("productIds", z::array(id())),
    ])
}

pub fn settings_schema() -> Schema {
    z::object([
        ("currency", currency()),
        ("pricesIncludeTax", z::boolean()),
        ("automaticTax", z::boolean()),
        ("taxRates", z::array(tax_rate())),
        ("reminderDays", z::array(z::number().int())),
        ("lateFee", z::object([("amount", money_schema()), ("afterDays", z::number().int())]).nullable()),
        ("retries", z::object([("afterDays", z::array(z::number().int())), ("thenCancel", z::boolean())])),
        ("methods", z::object([("invoices", z::array(payment_method_kind())), ("links", z::array(payment_method_kind())), ("forms", z::array(payment_method_kind()))])),
        ("guestCheckout", z::boolean()),
    ])
}

pub fn coupon() -> Schema {
    z::object([
        ("id", id()),
        ("code", z::string()),
        ("name", z::string().nullable()),
        ("percentOffBps", bps().nullable()),
        ("amountOff", money_schema().nullable()),
        ("productIds", z::array(id())),
        ("startsAt", instant().nullable()),
        ("endsAt", instant().nullable()),
        ("maxRedemptions", z::number().int().nullable()),
        ("perCustomer", z::number().int().nullable()),
        ("duration", z::enumeration(&["once", "repeating", "forever"])),
        ("cycles", z::number().int().nullable()),
        ("redemptions", z::number().int()),
        ("active", z::boolean()),
        ("createdAt", instant()),
    ])
}

pub fn payment_method_used() -> Schema {
    z::enumeration(&["card", "apple-pay", "google-pay", "bank-debit", "bank-transfer", "pay-later", "cash", "check", "gift-card", "other"])
}

pub fn payment() -> Schema {
    z::object([
        ("id", id()),
        ("providerPaymentId", z::string().nullable()),
        ("paymentAccountId", id().nullable()),
        ("amount", money_schema()),
        ("tax", money_schema()),
        ("tip", money_schema()),
        ("fee", money_schema()),
        ("refunded", money_schema()),
        ("refunding", money_schema()),
        ("method", payment_method_used()),
        ("status", z::enumeration(&["processing", "succeeded", "failed"])),
        ("note", z::string().nullable()),
        ("contactId", id().nullable()),
        ("invoiceId", id().nullable()),
        ("orderId", id().nullable()),
        ("subscriptionId", id().nullable()),
        ("imported", z::boolean()),
        ("createdAt", instant()),
        ("check", z::object([("url", z::string())]).optional()),
    ])
}

pub fn invoice_line() -> Schema {
    z::object([
        ("id", id()),
        ("kind", z::enumeration(&["item", "late-fee"])),
        ("productId", id().nullable()),
        ("priceId", id().nullable()),
        ("description", z::string()),
        ("quantity", z::number().int()),
        ("unitAmount", money_schema()),
        ("discount", money_schema().nullable()),
        ("taxRateId", id().nullable()),
        ("taxRateBps", bps()),
        ("tax", money_schema()),
        ("total", money_schema()),
        ("optional", z::boolean()),
    ])
}

pub fn discount() -> Schema {
    z::object([("amount", money_schema().nullable()), ("bps", bps().nullable())])
}

pub fn tips() -> Schema {
    z::object([("percentBps", z::array(bps()).nullable()), ("amounts", z::array(money_schema()).nullable())])
}

pub fn payment_part() -> Schema {
    z::object([
        ("id", id()),
        ("dueOn", local_date()),
        ("amount", money_schema()),
        ("fee", money_schema()),
        ("bps", bps().nullable()),
        ("paid", money_schema()),
        ("status", z::enumeration(&["paid", "partly-paid", "due", "overdue", "upcoming"])),
    ])
}

pub fn fee_every() -> Schema {
    z::object([("count", z::whole_number_in(Some(1.0), Some(365.0))), ("unit", z::enumeration(&["day", "month"]))])
}

pub fn late_fee() -> Schema {
    z::object([
        ("kind", z::enumeration(&["none", "amount", "percent"])),
        ("amount", money_schema().nullable()),
        ("bps", bps().nullable()),
        ("graceDays", z::number().int()),
        ("every", fee_every().nullable()),
        ("max", money_schema().nullable()),
    ])
}

pub fn invoice_attachment() -> Schema {
    z::object([("fileId", id()), ("name", z::string()), ("contentType", z::string()), ("size", z::number().int())])
}

pub fn invoice_status() -> Schema {
    z::enumeration(&["draft", "sent", "processing", "partly-paid", "paid", "refunded", "partly-refunded", "overdue", "void"])
}

pub fn invoice() -> Schema {
    z::object([
        ("id", id()),
        ("number", z::string()),
        ("name", z::string().nullable()),
        ("contactId", id()),
        ("companyId", id().nullable()),
        ("opportunityId", id().nullable()),
        ("subscriptionId", id().nullable()),
        ("status", invoice_status()),
        ("currency", currency()),
        ("lines", z::array(invoice_line())),
        ("subtotal", money_schema()),
        ("tax", money_schema()),
        ("total", money_schema()),
        ("amountPaid", money_schema()),
        ("amountRefunded", money_schema()),
        ("amountRefunding", money_schema()),
        ("amountDue", money_schema()),
        ("issuedOn", local_date()),
        ("dueOn", local_date()),
        ("allowPartial", z::boolean()),
        ("methods", z::array(payment_method_kind())),
        ("paymentAccountId", id().nullable()),
        ("payUrl", z::string()),
        ("sentAt", instant().nullable()),
        ("voidedAt", instant().nullable()),
        ("createdAt", instant()),
        ("terms", z::string().nullable()),
        ("discount", discount().nullable()),
        ("discountTotal", money_schema()),
        ("automaticTax", z::boolean().nullable()),
        ("tips", tips().nullable()),
        ("paymentSchedule", z::array(payment_part()).nullable()),
        ("nextDueOn", local_date()),
        ("lateFee", late_fee().nullable()),
        ("attachments", z::array(invoice_attachment())),
    ])
}

pub fn invoice_figure() -> Schema {
    z::object([("count", z::number().int().min(0)), ("totals", z::array(money_schema()))])
}

pub fn invoice_figures() -> Schema {
    z::object([("draft", invoice_figure()), ("due", invoice_figure()), ("overdue", invoice_figure()), ("received", invoice_figure())])
}

pub fn line_input() -> Schema {
    z::object([
        ("priceId", id().optional()),
        ("variantId", id().optional()),
        ("description", z::string().optional()),
        ("quantity", z::whole_number_in(Some(1.0), None).default(json!(1))),
        ("unitAmount", line_money_input().optional()),
        ("taxRateId", id().optional()),
        ("optional", z::boolean().optional()),
    ])
}

pub fn line_given() -> Schema {
    line_input().extend([("unitAmount", money_schema().optional())])
}

pub fn send_result() -> Schema {
    z::object([("channel", channel()), ("sent", z::boolean()), ("reason", z::string().nullable())])
}

pub fn invoice_schedule() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string().nullable()),
        ("contactId", id()),
        ("interval", z::enumeration(&["week", "month", "year"])),
        ("every", z::number().int()),
        ("startsOn", local_date()),
        ("timeZone", time_zone()),
        ("count", z::number().int().nullable()),
        ("endsOn", local_date().nullable()),
        ("lines", z::array(line_given())),
        ("upcoming", z::array(local_date())),
        ("nextIssueOn", local_date().nullable()),
        ("issuedInvoiceIds", z::array(id())),
        ("autoCharge", z::boolean()),
        ("paymentMethodId", id().nullable()),
        ("channels", z::array(channel())),
    ])
}

pub fn estimate() -> Schema {
    z::object([
        ("id", id()),
        ("number", z::string()),
        ("status", z::enumeration(&["draft", "sent", "accepted", "declined", "expired"])),
        ("lines", z::array(invoice_line())),
        ("total", money_schema()),
        ("expiresOn", local_date()),
        ("convertToInvoice", z::boolean()),
        ("title", z::string().nullable()),
        ("terms", z::string().nullable()),
        ("recipients", z::array(z::object([("contactId", id()), ("url", madops_base::kit::bearer_text(z::string()).nullable())]))),
        ("answeredBy", id().nullable()),
        ("declineReason", z::string().nullable()),
        ("invoiceId", id().nullable()),
        ("createdAt", instant()),
    ])
}

pub fn payment_link() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string().nullable()),
        ("url", z::string()),
        ("active", z::boolean()),
        (
            "items",
            z::array(z::object([
                ("priceId", id()),
                ("quantity", z::number().int()),
                ("adjustable", z::object([("min", z::number().int()), ("max", z::number().int())]).nullable()),
            ])),
        ),
        ("paymentAccountId", id().nullable()),
        ("createdAt", instant()),
    ])
}

pub fn link_item() -> Schema {
    z::object([
        ("priceId", id()),
        ("quantity", z::whole_number_in(Some(1.0), None).default(json!(1))),
        ("adjustable", z::object([("min", z::whole_number_in(Some(1.0), None)), ("max", z::whole_number_in(Some(1.0), None))]).optional()),
    ])
}

pub fn shipping_rate() -> Schema {
    z::object([
        ("id", id()),
        ("label", z::string()),
        ("countries", z::array(country_code())),
        ("kind", z::enumeration(&["flat", "weight", "total", "pickup"])),
        ("amount", money_schema().nullable()),
        ("freeAbove", money_schema().nullable()),
        ("active", z::boolean()),
    ])
}

pub fn order_line() -> Schema {
    z::object([
        ("id", id()),
        ("productId", id().nullable()),
        ("priceId", id().nullable()),
        ("variantId", id().nullable()),
        ("description", z::string()),
        ("quantity", z::number().int()),
        ("fulfilled", z::number().int()),
        ("unitAmount", money_schema()),
        ("total", money_schema()),
    ])
}

pub fn order() -> Schema {
    z::object([
        ("id", id()),
        ("number", z::string()),
        ("contactId", id().nullable()),
        ("status", z::enumeration(&["unpaid", "paid", "partly-refunded", "refunded"])),
        ("fulfilment", z::enumeration(&["unfulfilled", "partial", "fulfilled"])),
        ("lines", z::array(order_line())),
        ("shipping", money_schema().nullable()),
        ("pickup", z::boolean()),
        ("tax", money_schema()),
        ("discount", money_schema()),
        ("total", money_schema()),
        ("couponCode", z::string().nullable()),
        ("tracking", z::object([("carrier", z::string().nullable()), ("number", z::string())]).nullable()),
        ("paymentIds", z::array(id())),
        ("paymentAccountId", id().nullable()),
        ("subscriptionId", id().nullable()),
        ("imported", z::boolean()),
        ("source", z::string().nullable()),
        ("createdAt", instant()),
    ])
}

pub fn checkout_status() -> Schema {
    z::enumeration(&["open", "awaiting-payment", "paid", "failed", "abandoned", "recovered", "closed"])
}

pub fn checkout() -> Schema {
    z::object([
        ("id", id()),
        ("status", checkout_status()),
        ("email", z::string().nullable()),
        ("phone", z::string().nullable()),
        ("contactId", id().nullable()),
        ("lines", z::array(order_line())),
        ("subtotal", money_schema()),
        ("discount", money_schema()),
        ("shipping", money_schema().nullable()),
        ("tax", money_schema()),
        ("total", money_schema()),
        ("couponCode", z::string().nullable()),
        ("shippingOptions", z::array(shipping_rate())),
        ("changes", z::array(z::object([("lineId", id().nullable()), ("kind", z::enumeration(&["price", "sold-out", "removed"])), ("message", z::string())]))),
        ("orderId", id().nullable()),
        ("subscriptionId", id().nullable()),
        ("payUrl", z::string()),
        ("createdAt", instant()),
    ])
}

pub fn bank_check() -> Schema {
    z::object([("url", z::string())])
}

pub fn processing_fee_shown() -> Schema {
    z::object([("basisPoints", z::number().int()), ("flat", money_schema().nullable()), ("methods", z::array(payment_method_kind())), ("onDueNow", money_schema())]).nullable()
}

pub fn checkout_page() -> Schema {
    z::object([
        ("business", z::string()),
        ("businessLogoUrl", business_logo_schema()),
        ("theme", checkout_theme_schema()),
        ("checkout", checkout()),
        ("fieldsUrl", z::string().nullable()),
        ("provider", provider_schema()),
        ("returnUrl", z::string().nullable()),
        ("agreement", z::string().nullable()),
        ("askPayer", z::boolean()),
        ("ships", z::boolean()),
        ("check", bank_check().nullable()),
        ("manualMethods", z::array(offered_manual_method())),
        ("processingFee", processing_fee_shown()),
        ("awaiting", offered_manual_method().extend([("released", z::boolean())]).nullable()),
        (
            "upsells",
            z::array(z::object([
                ("priceId", id()),
                ("name", z::string()),
                ("amount", money_schema()),
                ("interval", z::enumeration(&["day", "week", "month", "year"]).nullable()),
            ])),
        ),
    ])
}

pub fn customer() -> Schema {
    z::object([
        ("email", z::string().optional()),
        ("phone", z::string().optional()),
        ("firstName", z::string().optional()),
        ("lastName", z::string().optional()),
        ("address", postal_address().optional()),
    ])
}

pub fn export_job() -> Schema {
    z::object([("id", id()), ("status", z::enumeration(&["queued", "running", "finished"])), ("count", z::number().int()), ("fileId", id().nullable())])
}

pub fn transaction_source() -> Schema {
    z::enumeration(&["invoice", "payment-link", "checkout", "subscription", "import", "direct", "account-sale", "payout"])
}

pub fn transaction() -> Schema {
    z::object([
        ("id", id()),
        ("kind", z::enumeration(&["payment", "refund", "payout"])),
        ("amount", money_schema()),
        ("method", z::string()),
        ("status", z::enumeration(&["processing", "succeeded", "failed", "pending"])),
        ("paymentAccountId", id().nullable()),
        ("contactId", id().nullable()),
        ("companyId", id().nullable()),
        ("opportunityId", id().nullable()),
        ("invoiceId", id().nullable()),
        ("orderId", id().nullable()),
        ("subscriptionId", id().nullable()),
        ("reference", z::object([("module", z::string()), ("id", id())]).nullable()),
        ("at", instant()),
        ("provider", z::string().nullable()),
        ("source", transaction_source()),
        ("refunded", money_schema().nullable()),
        ("refunding", money_schema().nullable()),
        ("refundable", money_schema().nullable()),
        ("tip", money_schema().nullable()),
        ("fee", money_schema().nullable()),
        ("dispute", z::object([("status", z::enumeration(&["created", "won", "lost"])), ("amount", money_schema())]).nullable()),
    ])
}

pub fn subscription() -> Schema {
    z::object([
        ("id", id()),
        ("contactId", id()),
        ("priceId", id()),
        ("quantity", z::number().int()),
        ("status", z::enumeration(&["active", "paused", "past-due", "cancelled", "moving"])),
        ("paymentAccountId", id()),
        ("paymentMethodId", id().nullable()),
        ("currentPeriodEnd", instant()),
        ("cancelAtPeriodEnd", z::boolean()),
        ("resumesOn", local_date().nullable()),
        ("couponCode", z::string().nullable()),
        ("movedToId", id().nullable()),
        ("scheduledChange", z::object([("priceId", id()), ("quantity", z::number().int()), ("at", instant())]).nullable()),
        ("createdAt", instant()),
        ("startsAt", instant().nullable()),
    ])
}

pub fn subscription_listed() -> Schema {
    subscription().extend([
        ("provider", z::string().nullable()),
        ("source", z::enumeration(&["checkout", "move", "manual"])),
        ("productId", id().nullable()),
        ("productName", z::string().nullable()),
        ("unitAmount", money_schema().nullable()),
        ("recurring", recurring().nullable()),
    ])
}

pub fn refund() -> Schema {
    z::object([
        ("id", id()),
        ("paymentId", id()),
        ("amount", money_schema()),
        ("fee", money_schema()),
        ("status", z::enumeration(&["pending", "succeeded", "failed"])),
        ("paymentAccountId", id().nullable()),
        ("reason", z::string().nullable()),
        ("failure", z::string().nullable()),
    ])
}

pub fn saved_card() -> Schema {
    z::object([
        ("id", id()),
        ("contactId", id()),
        ("brand", z::string()),
        ("last4", z::string().regex("^\\d{4}$", None)),
        ("expMonth", z::number().int()),
        ("expYear", z::number().int()),
        ("paymentAccountId", id()),
        ("agreement", z::object([("text", z::string()), ("at", instant())])),
        ("removedAt", instant().nullable()),
    ])
}

pub fn card_link_page() -> Schema {
    z::object([
        ("business", z::string()),
        ("businessLogoUrl", business_logo_schema()),
        ("theme", checkout_theme_schema()),
        ("agreement", z::string()),
        ("status", z::enumeration(&["open", "agreed", "saved"])),
        ("fieldsUrl", z::string().nullable()),
        ("provider", provider_schema()),
        ("card", z::object([("brand", z::string()), ("last4", z::string()), ("expMonth", z::number().int()), ("expYear", z::number().int())]).nullable()),
        ("expiresAt", instant()),
        ("check", bank_check().nullable().optional()),
    ])
}

pub fn gift_card() -> Schema {
    z::object([("id", id()), ("code", z::string()), ("initial", money_schema()), ("balance", money_schema()), ("contactId", id().nullable())])
}

pub fn gift_card_listed() -> Schema {
    z::object([("id", id()), ("last4", z::string()), ("initial", money_schema()), ("balance", money_schema()), ("contactId", id().nullable())])
}

pub fn usd(units: f64) -> Value {
    json!({ "amountMicros": (units * 1_000_000.0).round() as i64, "currency": "USD" })
}
