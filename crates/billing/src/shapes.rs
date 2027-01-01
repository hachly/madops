// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::z::{self, Schema};

pub fn id() -> Schema {
    z::uuid()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn local_date() -> Schema {
    z::bounded_local_date()
}

fn currency() -> Schema {
    z::string().regex("^[A-Z]{3}$", None)
}

pub fn money() -> Schema {
    z::object([
        ("amountMicros", z::number().int()),
        ("currency", currency()),
    ])
}

pub fn postal_address() -> Schema {
    z::object([
        ("lines", z::array(z::string().trim().min(1)).min(1).max(4)),
        ("city", z::string().trim().min(1)),
        ("region", z::string().nullable()),
        ("postalCode", z::string().nullable()),
        ("country", z::string().regex("^[A-Z]{2}$", None)),
    ])
}

pub fn page_input() -> Schema {
    z::object([
        ("cursor", z::string().optional()),
        ("limit", z::coerce_number().int().min(1).max(200).optional()),
    ])
}

fn count() -> Schema {
    z::number().int().nonnegative()
}

pub fn plan() -> Schema {
    z::object([
        ("id", z::string().min(1)),
        ("name", z::string()),
        ("price", money()),
        ("launchPrice", money().nullable()),
        ("includedSubAccounts", count().nullable()),
        ("subAccountLimit", z::number().int().positive().nullable()),
        ("extraMinimum", money().nullable()),
        ("trialDays", count()),
        (
            "limits",
            z::object([
                ("contacts", count().nullable()),
                ("activeWorkflows", count().nullable()),
                ("sites", count().nullable()),
                ("calendars", count().nullable()),
            ]),
        ),
        ("branding", z::enumeration(&["none", "domains", "full"])),
        ("rebilling", z::boolean()),
        ("ownCarrier", z::boolean()),
        ("annualMonths", z::number().int().positive().nullable()),
    ])
}

pub fn interval() -> Schema {
    z::enumeration(&["month", "year"])
}

pub fn card() -> Schema {
    z::object([
        ("brand", z::string()),
        ("last4", z::string().regex("^\\d{4}$", None)),
        ("expMonth", z::number().int()),
        ("expYear", z::number().int()),
    ])
}

pub fn bank_check() -> Schema {
    z::object([("url", z::string())])
}

pub fn billing_details() -> Schema {
    z::object([
        ("name", z::string().nullable()),
        ("email", z::string().nullable()),
        ("address", postal_address().nullable()),
        ("taxId", z::string().nullable()),
    ])
}

pub fn billing() -> Schema {
    z::object([
        ("enabled", z::boolean()),
        (
            "status",
            z::enumeration(&["none", "trialing", "active", "past_due", "ended"]),
        ),
        ("suspended", z::boolean()),
        ("subscriptionId", id().nullable()),
        ("plan", plan().nullable()),
        ("trialEndsAt", instant().nullable()),
        ("trialUsed", z::boolean()),
        ("currentPeriodStart", instant().nullable()),
        ("currentPeriodEnd", instant().nullable()),
        ("cancelAt", instant().nullable()),
        ("card", card().nullable()),
        ("details", billing_details()),
        ("credit", money()),
        ("openInvoiceId", id().nullable()),
        ("pastDueSince", instant().nullable()),
        ("suspendsAt", instant().nullable()),
        ("suspendedAt", instant().nullable()),
        ("suggestedPlanId", z::string().nullable()),
        ("interval", interval()),
        ("nextInterval", interval().nullable()),
    ])
}

pub fn active_sub_account() -> Schema {
    z::object([
        ("subAccountId", id()),
        ("name", z::string()),
        ("firstActiveAt", instant()),
        ("firstActivity", z::string()),
        ("usage", money()),
    ])
}

pub fn extra_line() -> Schema {
    z::object([
        ("subAccountId", id()),
        ("usage", money()),
        ("owed", money()),
    ])
}

pub fn estimate() -> Schema {
    z::object([
        ("periodStart", instant()),
        ("periodEnd", instant()),
        ("plan", plan()),
        ("planPrice", money()),
        ("active", z::number().int()),
        ("included", z::number().int()),
        ("extras", z::array(extra_line())),
        ("extrasTotal", money()),
        ("credit", money()),
        ("subtotal", money()),
        ("tax", money()),
        ("total", money()),
        ("unpaid", money().optional()),
        ("workings", z::array(z::string()).min(1)),
    ])
}

pub fn invoice_line() -> Schema {
    z::object([
        (
            "kind",
            z::enumeration(&["plan", "extra", "proration", "credit", "resale"]),
        ),
        ("description", z::string()),
        ("amount", money()),
        ("subAccountId", id().nullable()),
        ("usage", money().nullable()),
    ])
}

pub fn attempt() -> Schema {
    z::object([
        ("at", instant()),
        ("outcome", z::enumeration(&["paid", "declined"])),
        ("reason", z::string().nullable()),
    ])
}

pub fn invoice() -> Schema {
    z::object([
        ("id", id()),
        ("number", z::string().min(1)),
        ("status", z::enumeration(&["open", "paid", "void"])),
        ("periodStart", instant()),
        ("periodEnd", instant()),
        ("issuedAt", instant()),
        ("lines", z::array(invoice_line())),
        ("subtotal", money()),
        ("tax", money()),
        ("total", money()),
        ("billedTo", billing_details()),
        ("attempts", z::array(attempt())),
        ("nextAttemptAt", instant().nullable()),
        ("paidAt", instant().nullable()),
        ("paymentId", z::string().nullable()),
        (
            "paidWith",
            z::object([("brand", z::string()), ("last4", z::string())]).nullable(),
        ),
        ("receiptId", id().nullable()),
    ])
}

pub fn proration() -> Schema {
    z::object([
        ("charged", money().nullable()),
        ("credited", money().nullable()),
    ])
}
