// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::z::{self, Schema};
use serde_json::{Value, json};

pub fn id() -> Schema {
    z::uuid()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn local_date() -> Schema {
    z::bounded_local_date()
}

pub fn currency() -> Schema {
    z::string().regex("^[A-Z]{3}$", None)
}

pub fn money() -> Schema {
    z::object([("amountMicros", z::big_whole_number()), ("currency", currency())])
}

pub fn month() -> Schema {
    z::bounded_month()
}

pub fn month_input() -> Schema {
    z::with_sane_years(
        z::string().regex(r"^\d{4}-(0[1-9]|1[0-2])(-\d{2})?$", Some("Use a month, like 2026-11 (a date in it, like 2026-11-01, works too).")),
        "a month",
        Some(&format!("^{}-(0[1-9]|1[0-2])(-\\d{{2}})?$", z::SANE_YEAR_PATTERN)),
    )
    .transform(|v| match v {
        Value::String(text) => Value::String(text.chars().take(7).collect()),
        other => other,
    })
}

pub fn page_input() -> Schema {
    z::object([("cursor", z::string().optional()), ("limit", z::coerce_number().int().gte(1).lte(200).optional())])
}

pub fn row_view() -> Schema {
    z::object([("available", money()), ("reserved", money())])
}

pub fn slice_view() -> Schema {
    z::object([("subAccountId", id()), ("name", z::string()), ("available", money()), ("reserved", money()), ("owed", money())])
}

pub fn alert_level() -> Schema {
    money().nullable().optional()
}

pub fn auto_recharge() -> Schema {
    z::object([("subAccountId", id().nullable()), ("on", z::boolean()), ("threshold", money()), ("amount", money()), ("monthlyLimit", money()), ("usedThisMonth", money()), ("stoppedReason", z::string().nullable())])
}

pub fn sub_account_wallet_view() -> Schema {
    z::object([("subAccountId", id()), ("available", money()), ("reserved", money()), ("paused", z::boolean()), ("alertLevel", alert_level()), ("autoRecharge", auto_recharge().nullable().optional()), ("topUpsWaiting", z::array(z::object([("id", id()), ("amount", money()), ("since", instant()), ("operationId", z::string().nullable())])).optional())])
}

pub fn account_wallet_view() -> Schema {
    z::object([("balance", money()), ("row", money()), ("reserved", money()), ("owed", money()), ("slices", z::array(slice_view())), ("purged", z::array(z::object([("subAccountId", id()), ("name", z::string()), ("available", money()), ("reserved", money()), ("topUps", z::array(z::object([("paymentId", z::string()), ("postedAt", instant()), ("amount", money())])))]))), ("paused", z::boolean()), ("promotional", z::object([("unspent", money()), ("writtenOff", z::boolean())])), ("topUpLimit", z::object([("daily", money()), ("usedToday", money()), ("resetsAt", instant())])), ("topUpsWaiting", z::array(z::object([("id", id()), ("amount", money()), ("since", instant()), ("operationId", z::string().nullable())]))), ("autoRecharge", auto_recharge().nullable()), ("alertLevel", alert_level())])
}

pub fn billing_card() -> Schema {
    z::object([("subAccountId", id()), ("paymentAccountId", id().nullable()), ("card", z::object([("brand", z::string()), ("last4", z::string()), ("expMonth", z::number().int()), ("expYear", z::number().int())]))])
}

pub fn amount() -> Schema {
    z::object([("amount", z::number()), ("currency", currency())])
}

pub fn wallet_summary() -> Schema {
    z::object([("month", month()), ("account", z::object([("left", amount()), ("spentThisMonth", amount())]).optional()), ("subAccounts", z::array(z::object([("id", id()), ("name", z::string()), ("paidBy", z::enumeration(&["account", "sub-account"])), ("slice", amount().optional()), ("wallet", amount().optional()), ("spentThisMonth", amount().optional())])))])
}

pub fn wallet_view() -> Schema {
    z::object([("account", account_wallet_view().nullable()), ("accountPays", z::boolean().optional()), ("paysHere", z::boolean().optional()), ("subAccountWallet", sub_account_wallet_view().nullable()), ("note", z::string().optional()), ("summary", wallet_summary().optional())])
}

pub fn top_up() -> Schema {
    z::object([("id", id()), ("amount", money()), ("tax", money()), ("total", money()), ("paymentId", z::string()), ("paymentAccountId", z::union(vec![id(), z::literal(json!("platform"))])), ("liability", z::enumeration(&["ours", "account"])), ("receiptId", id()), ("postedAt", instant())])
}

pub fn receipt() -> Schema {
    z::object([("id", id()), ("kind", z::enumeration(&["topup", "client-topup", "statement"])), ("amount", money()), ("tax", money()), ("issuedAt", instant()), ("topUpId", id().nullable()), ("month", month().nullable()), ("brandId", id().nullable()), ("fileId", id().nullable())])
}

pub fn reservation_state() -> Schema {
    z::enumeration(&["held", "unknown", "settled", "expired", "released_unmatched"])
}

pub fn reservation() -> Schema {
    z::object([("id", id()), ("subAccountId", id()), ("opId", z::string()), ("item", z::string()), ("units", z::number().int()), ("state", reservation_state()), ("priceVersion", z::number().int()), ("slice", z::object([("reserved", money()), ("settled", money()), ("released", money())]).nullable()), ("subAccountWallet", z::object([("reserved", money()), ("settled", money()), ("released", money())]).nullable()), ("extensions", z::number().int()), ("createdAt", instant()), ("closedAt", instant().nullable())])
}

pub fn reversal() -> Schema {
    z::object([("id", id()), ("status", z::enumeration(&["requested", "applied", "failed"])), ("failure", z::string().nullable())])
}

pub fn usage_event() -> Schema {
    z::object([("id", id()), ("subAccountId", id()), ("opId", z::string()), ("item", z::string()), ("direction", z::enumeration(&["outbound", "inbound", "emergency"])), ("units", z::number().int()), ("unitsOut", z::number().int()), ("priceVersion", z::number().int()), ("outcome", z::enumeration(&["settled", "charged", "charged_late", "deferred", "released", "rejected", "own_key", "emergency"])), ("charge", money().nullable()), ("clientCharge", money().nullable()), ("ownProvider", z::boolean()), ("providerRef", z::string().nullable()), ("happenedAt", instant()), ("reversal", reversal().nullable())])
}

pub fn cap() -> Schema {
    z::object([("subAccountId", id()), ("daily", money().nullable()), ("monthly", money().nullable()), ("spentToday", money().nullable()), ("spentThisMonth", money().nullable()), ("resetsAt", instant()), ("clientTopUpsPerDay", money().nullable())])
}

pub fn alerts() -> Schema {
    z::object([("subAccountId", id().nullable()), ("level", money().nullable())])
}

pub fn export_job() -> Schema {
    z::object([("id", id()), ("status", z::enumeration(&["queued", "running", "finished"])), ("count", z::number().int()), ("fileId", id().nullable())])
}

pub fn reconciliation_item() -> Schema {
    z::object([("id", id()), ("day", local_date()), ("provider", z::string()), ("kind", z::enumeration(&["cost-adjust", "unattributed", "missing", "row-check", "below-cost"])), ("usageId", id().nullable()), ("providerRef", z::string().nullable()), ("amount", money()), ("providerStatus", z::string().nullable()), ("openSince", instant().nullable())])
}

pub fn page(key: &str, item: Schema) -> Schema {
    z::object([(key, z::array(item)), ("cursor", z::string().nullable())])
}
