// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::{ID, TAG};
use madops_base::shared::money_input::{MoneyInputRules, money_input, money_input_any_currency};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::checkout_theme::{business_logo_schema, page_theme_schema, provider_schema};
use crate::manual_methods::offered_manual_method;
use crate::pricing::tax_rows_schema;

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

pub fn sold_tax_schema() -> Schema {
    z::object([("rate", z::number()), ("amount", money_schema()), ("onTop", z::boolean())]).nullable().optional()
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

pub fn tax_bps() -> Schema {
    z::number().describe("In basis points: 2000 is 20%, 887.5 is 8.875%.")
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
    z::object([
        ("interval", z::enumeration(&["day", "week", "month", "year"])),
        ("every", z::whole_number_in(Some(1.0), None).default(json!(1))),
        ("payments", z::whole_number_in(Some(2.0), Some(120.0)).optional().describe("How many payments it takes, the first one included: it ends by itself after the last. Left out, it runs until cancelled.")),
    ])
}

pub fn price() -> Schema {
    z::object([("id", id()), ("amount", money_schema()), ("recurring", recurring().nullable()), ("active", z::boolean()), ("inStore", z::boolean()), ("replacedBy", id().nullable().describe("On a price no longer on sale because it was changed: the price sold in its place."))])
}

fn price_recurring_input() -> Schema {
    recurring().extend([(
        "payments",
        z::whole_number_in(Some(2.0), Some(120.0))
            .nullable()
            .optional()
            .describe("How many payments it takes, the first one included: it ends by itself after the last. null: it runs until cancelled. Left out, a price named by its id keeps the number it has, and a new one runs until cancelled."),
    )])
}

pub fn price_input() -> Schema {
    z::object([
        ("id", id().optional()),
        ("amount", money_input_schema()),
        ("recurring", price_recurring_input().nullable().optional().describe("How it repeats; null: it is paid once. Left out, a price named by its id keeps what it had, and a new one is paid once.")),
        ("active", z::boolean().optional()),
        ("inStore", z::boolean().optional().describe("false keeps the price out of stores, such as a special offer's: it still sells by the payment link, form or offer that names it. Left out, a listed price keeps what it had, and a new one is shown.")),
    ])
}

pub fn variant() -> Schema {
    z::object([
        ("id", id()),
        ("options", z::record(z::string(), z::string())),
        ("sku", z::string()),
        ("stock", z::number().int().nullable()),
        ("price", money_schema().nullable()),
        ("imageUrl", z::string().nullable()),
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
        ("moreImageUrls", z::array(z::string())),
        ("collection", z::string().nullable()),
        ("taxCode", z::string().nullable()),
        ("seo", product_seo()),
        ("prices", z::array(price())),
        ("options", z::array(z::object([("option", z::string()), ("values", z::array(z::string()))]))),
        ("variants", z::array(variant())),
        ("allowBackorders", z::boolean()),
        ("ships", z::boolean()),
        ("giftCard", z::boolean()),
        ("weightGrams", z::number().int().nullable()),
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
        ("rateBps", tax_bps()),
        ("region", z::object([("country", country_code()), ("city", z::string().nullable()), ("region", z::string().nullable())]).nullable()),
        ("productIds", z::array(id())),
        ("onDelivery", z::boolean()),
    ])
}

pub fn settings_schema() -> Schema {
    z::object([
        ("currency", currency()),
        ("pricesIncludeTax", z::boolean()),
        ("automaticTax", z::boolean()),
        ("automaticTaxOnDelivery", z::boolean()),
        ("taxRates", z::array(tax_rate())),
        ("reminderDays", z::array(z::number().int())),
        ("lateFee", z::object([("amount", money_schema()), ("afterDays", z::number().int())]).nullable()),
        ("retries", z::object([("afterDays", z::array(z::number().int())), ("thenCancel", z::boolean())])),
        ("methods", z::object([("invoices", z::array(payment_method_kind())), ("links", z::array(payment_method_kind())), ("forms", z::array(payment_method_kind()))])),
        ("guestCheckout", z::boolean()),
        ("giftCards", z::boolean().describe("Whether a gift card is for sale here, or one still holds money.")),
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
    z::enumeration(&["card", "apple-pay", "google-pay", "bank-debit", "bank-transfer", "pay-later", "cash", "card-in-person", "check", "gift-card", "other"])
}

pub fn payment_status() -> Schema {
    z::enumeration(&["processing", "succeeded", "failed", "taken-back"])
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
        ("methodName", z::string().nullable().describe("The business's own name for the way it was paid, with method other.")),
        ("status", payment_status()),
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
        ("kind", z::enumeration(&["item", "late-fee", "closed"])),
        ("productId", id().nullable()),
        ("priceId", id().nullable()),
        ("variantId", id().nullable()),
        ("description", z::string()),
        ("quantity", z::number().int()),
        ("unitAmount", money_schema()),
        ("discount", money_schema().nullable()),
        ("taxRateId", id().nullable()),
        ("noTax", z::boolean().optional()),
        ("taxRateBps", tax_bps()),
        ("tax", money_schema()),
        ("total", money_schema()),
        ("optional", z::boolean()),
        ("fromStock", z::number().int().optional().describe("How many this sale took from stock, by itself.")),
    ])
}

pub fn discount() -> Schema {
    z::object([("amount", money_schema().nullable()), ("bps", bps().nullable())])
}

pub fn deposit() -> Schema {
    discount().extend([("restDueOn", local_date().nullable())])
}

pub fn tips() -> Schema {
    z::object([("percentBps", z::array(bps()).nullable()), ("amounts", z::array(money_schema()).nullable())])
}

pub fn payment_part() -> Schema {
    z::object([
        ("id", id()),
        ("deposit", z::boolean()),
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
        ("version", z::number().int()),
        ("name", z::string().nullable()),
        ("contactId", id()),
        ("companyId", id().nullable()),
        ("billedCompany", z::array(z::string()).nullable().describe("The Company's name, address and tax number as the invoice shows them since it was sent.")),
        ("opportunityId", id().nullable()),
        ("subscriptionId", id().nullable()),
        ("status", invoice_status()),
        ("currency", currency()),
        ("lines", z::array(invoice_line())),
        ("subtotal", money_schema()),
        ("tax", money_schema()),
        ("taxes", tax_rows_schema().describe("The tax by its rate, and the amount it is charged on.")),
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
        ("noTax", z::boolean().optional().describe("No tax on this line, whatever rate would apply.")),
        ("optional", z::boolean().optional().describe("An extra the customer may add as they accept an estimate. Nowhere else can they pick it, so on an invoice or a document it is never charged.")),
    ])
}

pub fn pick_one() -> (&'static str, Schema) {
    ("pickOne", z::boolean().optional().describe("On an estimate or a document: one of the lines the customer picks exactly one of, such as repair, standard or premium. An optional line is an extra they may add."))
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
        ("companyId", id().nullable()),
        ("interval", z::enumeration(&["week", "month", "year"])),
        ("every", z::number().int()),
        ("startsOn", local_date()),
        ("timeZone", madops_base::shared::wall_clock::known_time_zone()),
        ("count", z::number().int().nullable()),
        ("endsOn", local_date().nullable()),
        ("lines", z::array(line_given())),
        ("upcoming", z::array(local_date())),
        ("nextIssueOn", local_date().nullable()),
        ("issuedInvoiceIds", z::array(id())),
        ("autoCharge", z::boolean()),
        ("paymentMethodId", id().nullable()),
        ("channels", z::array(channel())),
        ("dueDays", z::number().int().nullable()),
        ("currentTaxRule", z::boolean().describe("Whether the billed Company's address decides the tax, and an address without a state counts as the business's own. False on one from before that, until its lines or Company are saved.")),
    ])
}

pub fn estimate_status() -> Schema {
    z::enumeration(&["draft", "sent", "accepted", "declined", "expired", "withdrawn"])
}

pub fn estimate() -> Schema {
    z::object([
        ("id", id()),
        ("number", z::string()),
        ("version", z::number().int()),
        ("status", estimate_status()),
        (
            "lines",
            z::array(invoice_line().extend([
                ("chosen", z::boolean().describe("Whether the line counts in the total: every line that is not optional, and once accepted the optional ones the customer took.")),
                ("pickOne", z::boolean().describe("Whether it is one of the lines the customer picks exactly one of; those are optional too.")),
            ])),
        ),
        ("total", money_schema()),
        ("startsFrom", money_schema().nullable().describe("The least the customer can accept it for, while the total depends on what they choose; null once answered, or when it does not.")),
        ("expiresOn", local_date()),
        ("convertToInvoice", z::boolean()),
        ("deposit", deposit().nullable().describe("What is due when the customer accepts: an amount, or a share (bps) of the total. restDueOn null: the rest is due by the invoice settings' due days.")),
        ("opportunityId", id().nullable()),
        ("title", z::string().nullable()),
        ("terms", z::string().nullable()),
        ("recipients", z::array(z::object([("contactId", id()), ("url", madops_base::kit::bearer_text(z::string()).nullable())]))),
        ("answeredBy", id().nullable().describe("The recipient who accepted or declined it.")),
        ("answeredAt", instant().nullable().describe("When they answered; null for an answer given before this was kept.")),
        ("declineReason", z::string().nullable()),
        ("invoiceId", id().nullable()),
        ("sentAt", instant().nullable()),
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
        ("region", z::string().nullable()),
        ("city", z::string().nullable()),
        ("kind", z::enumeration(&["flat", "weight", "total", "pickup"])),
        ("amount", money_schema().nullable()),
        ("freeAbove", money_schema().nullable()),
        ("steps", z::array(z::object([("from", z::number().int()), ("amount", money_schema())]))),
        ("postalCodes", z::array(z::string())),
        ("days", z::array(weekday())),
        ("cutoff", z::string().nullable()),
        ("active", z::boolean()),
    ])
}

pub fn weekday() -> Schema {
    z::enumeration(&crate::deliveries::WEEKDAYS)
}

pub fn delivery() -> Schema {
    z::object([
        ("name", z::string().nullable()),
        ("phone", z::string().nullable()),
        ("buyer", z::string().nullable().describe("Who ordered it.")),
        ("rate", z::string().nullable()),
        ("address", postal_address().nullable()),
        ("day", local_date().nullable()),
        ("note", z::string().nullable().describe("The words for the card that goes with it.")),
        (
            "rateNow",
            z::object([("name", z::string().nullable()), ("price", money_schema().nullable())])
                .nullable()
                .describe("After a change of address: the shipping rate that serves it now, where that is another price than the order paid, name null where none does. Nothing was charged or refunded for it."),
        ),
    ])
}

pub fn tracking() -> Schema {
    z::object([("carrier", z::string().nullable()), ("number", z::string()), ("url", z::string().nullable())])
}

pub fn trial_terms(money: Schema) -> Schema {
    z::object([
        ("days", z::number().int()),
        ("paysFrom", local_date()),
        ("first", money.clone()),
        ("payments", z::number().int().nullable().describe("How many payments come to `first` before they come to `then`: null when they are the same.")),
        ("then", money),
    ])
}

fn opens_later() -> Schema {
    z::object([("on", local_date()), ("renewsOn", local_date().nullable())])
        .nullable()
        .describe("When its Offer opens on a later day: that day, and the day of the next payment of a plan paid today, whose first period counts from the opening.")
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
        ("recurring", recurring().nullable()),
        ("opens", opens_later()),
        (
            "trial",
            trial_terms(money_schema())
                .nullable()
                .describe("Its free trial: the day of the first payment, what that comes to and what each payment after it does, with tax."),
        ),
        ("giftCard", z::boolean()),
    ])
}

pub fn order() -> Schema {
    z::object([
        ("id", id()),
        ("number", z::string()),
        ("contactId", id().nullable()),
        ("status", z::enumeration(&["unpaid", "paid", "partly-refunded", "refunded"])),
        ("fulfilment", z::enumeration(&["unfulfilled", "partial", "fulfilled", "nothing-to-send"]).describe("nothing-to-send: nothing in it goes out, as its items were all refunded first or are a booked time.")),
        (
            "lines",
            z::array(order_line().extend([
                ("unitAmount", money_schema().nullable()),
                ("total", money_schema().nullable()),
                ("booking", z::boolean().describe("A time booked in a calendar: nothing to send or pick up.")),
                ("paid", money_schema().nullable().describe("What the buyer paid for it: less its part of the discount, with its tax.")),
                ("refunded", z::number().int()),
                ("restocked", z::number().int()),
                ("restockable", z::number().int().describe("How many of it came out of stock and are not back in it.")),
            ])),
        ),
        ("giftCards", z::array(gift_card_listed()).describe("The gift cards it sold, issued once it was paid.")),
        ("refundedAtProvider", money_schema().nullable().describe("Refunded in the payment provider's own dashboard, which changes no stock.")),
        ("refundedAsAmount", money_schema().nullable().describe("Refunded as an amount, naming none of its items.")),
        ("shipping", money_schema().nullable()),
        ("pickup", z::boolean()),
        ("delivery", delivery().nullable()),
        ("email", z::string().nullable().optional().describe("Where the mail about it goes: the email given for it, else its Contact's. Left out where it is not told, as for a Role that sees no emails.")),
        ("tax", money_schema().nullable()),
        ("discount", money_schema().nullable()),
        ("total", money_schema().nullable().describe("Every amount is null for a Role that packs orders without seeing payments.")),
        ("couponCode", z::string().nullable()),
        ("tracking", tracking().nullable()),
        ("trackings", z::array(tracking())),
        ("paymentIds", z::array(id())),
        ("paymentAccountId", id().nullable()),
        ("subscriptionId", id().nullable()),
        ("checkoutId", z::string().nullable()),
        ("madeContact", z::boolean().describe("This purchase added its buyer as a new Contact: nobody on file matched.")),
        ("disputeLost", z::boolean().describe("The payer's bank took a payment of this order back.")),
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
        ("shippingOptions", z::array(shipping_rate().extend([("firstDay", local_date().nullable().describe("The first day it can still come, where the rate delivers on certain days.")), ("closedDays", z::array(local_date()).describe("The dates from then on when the business is closed and nothing is delivered."))]))),
        ("changes", z::array(z::object([("lineId", id().nullable()), ("kind", z::enumeration(&["price", "sold-out", "removed", "coupon"])), ("message", z::string())]))),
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

pub fn rest_to_pay() -> Schema {
    z::object([("amount", money_schema()), ("on", local_date().nullable())]).describe("What a deposit leaves to pay, and the day the same card is charged for it: null when it is paid at the appointment.")
}

pub fn checkout_page() -> Schema {
    z::object([
        ("business", z::string()),
        ("businessLogoUrl", business_logo_schema()),
        ("theme", page_theme_schema()),
        ("checkout", checkout()),
        (
            "sold",
            z::array(z::object([("lineId", id()), ("description", z::string().nullable()), ("imageUrl", z::string().nullable()), ("rest", rest_to_pay().extend([("refund", z::object([("until", instant().nullable()), ("timeZone", z::string())]).optional())]).nullable()), ("dates", z::array(local_date()))]))
                .describe("What each line sells, in the seller's words and picture: the catalogue product's, and an Offer's own description and its course's or community's cover. For a deposit, the rest still to pay, and until when cancelling gives the deposit back (null when that time is past); for a series of appointments, the days it pays for."),
        ),
        ("fieldsUrl", z::string().nullable()),
        ("provider", provider_schema()),
        ("returnUrl", z::string().nullable()),
        ("agreement", z::string().nullable()),
        ("askPayer", z::boolean()),
        (
            "payer",
            z::object([("firstName", z::string().nullable()), ("lastName", z::string().nullable()), ("email", z::string().nullable()), ("phone", z::string().nullable())])
                .describe("What the payer typed here before, to go on from."),
        ),
        ("ships", z::boolean()),
        ("deliverTo", z::object([("address", postal_address().nullable()), ("day", local_date().nullable())]).nullable().describe("Where and when the form before this page was asked to deliver.")),
        ("shipsOnlyTo", country_code().nullable()),
        ("check", bank_check().nullable()),
        ("manualMethods", z::array(offered_manual_method())),
        ("onSale", z::boolean().describe("False while what it sells cannot be bought: the page shows it without a way to pay.")),
        ("processingFee", processing_fee_shown()),
        ("awaiting", offered_manual_method().extend([("released", z::boolean())]).nullable()),
        ("orderNumber", z::string().nullable()),
        ("processing", z::boolean()),
        ("receipt", z::boolean().describe("Whether the payer is sent a receipt.")),
        ("paid", z::object([("giftCard", money_schema()), ("fee", money_schema())]).nullable()),
        ("presents", z::array(z::object([("name", z::string()), ("on", local_date().nullable())])).describe("Who its gift cards go to by email, and the day the payer chose: null goes at once.")),
        (
            "choices",
            z::array(z::object([
                ("lineId", id()),
                ("name", z::string()),
                ("quantity", z::number().int()),
                ("adjustable", z::object([("min", z::number().int()), ("max", z::number().int().nullable())]).nullable()),
                ("variantId", id().nullable()),
                ("variants", z::array(z::object([("id", id()), ("name", z::string()), ("amount", money_schema()), ("left", z::number().int().nullable())]))),
            ])),
        ),
        (
            "upsells",
            z::array(z::object([
                ("priceId", id()),
                ("name", z::string()),
                ("amount", money_schema()),
                ("interval", z::enumeration(&["day", "week", "month", "year"]).nullable()),
                ("opens", opens_later()),
                ("trial", trial_terms(money_schema()).nullable()),
                ("recurring", recurring().nullable()),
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
        ("methodName", z::string().nullable()),
        ("status", z::enumeration(&["processing", "succeeded", "failed", "taken-back", "pending"])),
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
        ("dispute", z::object([("status", z::enumeration(&["inquiry", "closed", "created", "won", "lost"])), ("amount", money_schema())]).nullable()),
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
        ("paidDaysLeft", z::number().int().nullable().describe("While paused: the whole days already paid for (or of the free trial) that are kept; with 0, it is charged the day it resumes. The date of the next charge is nextCharge of payments.subscriptions.get: tell that one, don't count days. Null when it is not paused, was paused before pauses kept days, or waits for a start date nobody paid for yet.")),
        ("couponCode", z::string().nullable()),
        ("movedToId", id().nullable()),
        ("scheduledChange", z::object([("priceId", id()), ("quantity", z::number().int()), ("at", instant().nullable().describe("When it changes: at its next renewal. Null while past due (what it owes is charged first), while paused with no day to resume planned, and in lists of paused ones.")), ("plannedBy", z::enumeration(&["member", "business"]).nullable().describe("Whether the Member planned it in the Client Portal or the business did; null when that was not noted."))]).nullable()),
        ("createdAt", instant()),
        ("startsAt", instant().nullable()),
    ])
}

pub fn payments_made_schema() -> Schema {
    z::number().int().nullable().describe("How many payments a payment plan has taken, of its recurring.payments; null for a subscription with no end. Once they are equal its status is cancelled: it is paid in full, and what it bought stays.")
}

pub fn subscription_listed() -> Schema {
    subscription().extend([
        ("orderId", id().nullable().describe("The order that started it.")),
        ("provider", z::string().nullable()),
        ("source", z::enumeration(&["checkout", "move", "manual"])),
        ("productId", id().nullable()),
        ("productName", z::string().nullable()),
        ("unitAmount", money_schema().nullable()),
        ("recurring", recurring().nullable()),
        ("paymentsMade", payments_made_schema()),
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
        ("theme", page_theme_schema()),
        ("agreement", z::string()),
        ("status", z::enumeration(&["open", "agreed", "saved"])),
        ("fieldsUrl", z::string().nullable()),
        ("provider", provider_schema()),
        ("card", z::object([("brand", z::string()), ("last4", z::string()), ("expMonth", z::number().int()), ("expYear", z::number().int())]).nullable()),
        (
            "openPayment",
            z::object([("outcome", z::enumeration(&["paid", "processing", "refused"])), ("amount", money_schema().nullable())])
                .nullable()
                .describe("What became of the payment a subscription still owed when its new card was saved: charged at once. refused: it is still open. null when nothing was owed."),
        ),
        ("ended", z::boolean().describe("The subscription the link is for has ended, so it takes no card.")),
        ("chargedNow", money_schema().nullable().describe("What saving the card charges at once, tax included; null when nothing.")),
        ("expiresAt", instant()),
        ("check", bank_check().nullable().optional()),
    ])
}

pub fn gift_card() -> Schema {
    z::object([("id", id()), ("code", z::string()), ("initial", money_schema()), ("balance", money_schema()), ("contactId", id().nullable())])
}

pub fn gift_card_listed() -> Schema {
    z::object([
        ("id", id()),
        ("last4", z::string()),
        ("initial", money_schema()),
        ("balance", money_schema()),
        ("refunded", money_schema().describe("Taken off it by refunds of the order that sold it.")),
        ("contactId", id().nullable()),
        ("orderId", id().nullable().describe("The order that sold it; none for one issued by hand.")),
        ("orderNumber", z::string().nullable()),
        ("lineId", id().nullable()),
        ("sendAt", instant().nullable().describe("When its email goes, where the buyer chose a day.")),
        ("sentAt", instant().nullable()),
    ])
}

pub fn usd(units: f64) -> Value {
    json!({ "amountMicros": (units * 1_000_000.0).round() as i64, "currency": "USD" })
}
