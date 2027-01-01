// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_schema::{self as z, Schema};
use serde_json::json;

use super::prose::filled_in_schema;

pub const PDF_MAX_PAGES: u32 = 500;

pub fn currency_schema() -> Schema {
    z::string().regex("^[A-Z]{3}$", None)
}

pub fn money_schema() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", currency_schema())])
}

pub fn line_schema() -> Schema {
    z::object([("name", z::string()), ("description", z::string().optional()), ("quantity", z::number()), ("unitPrice", money_schema()), ("amount", money_schema())])
}

pub fn totals_schema() -> Schema {
    z::object([
        ("subtotal", money_schema()),
        ("discount", money_schema().optional()),
        ("taxes", z::array(z::object([("name", z::string()), ("rate", z::number()), ("base", money_schema().optional()), ("amount", money_schema())])).default(json!([]))),
        ("total", money_schema()),
        ("paid", money_schema().optional()),
        ("refunded", money_schema().optional()),
        ("amountDue", money_schema().optional()),
        ("parts", z::array(z::object([("label", z::string().max(100)), ("dueOn", z::string().max(40)), ("amount", money_schema())])).max(24).optional()),
        ("tipsNote", z::string().max(200).optional()),
    ])
}

pub fn signed_schema() -> Schema {
    z::object([("text", z::string().max(200).optional()), ("image", z::string().optional()), ("at", z::string().optional())])
}

pub fn certificate_schema() -> Schema {
    z::object([
        ("title", z::string().max(255)),
        ("documentId", z::string().max(64)),
        ("shownSha256", z::string().max(64)),
        ("completedAt", z::string()),
        (
            "recipients",
            z::array(z::object([
                ("name", z::string().max(200)),
                ("email", z::string().max(320)),
                ("role", z::string().max(40)),
                ("as", z::string().max(60).optional()),
                ("person", z::string().max(200).optional()),
                ("business", z::string().max(200).optional()),
            ]))
            .max(200),
        ),
        (
            "events",
            z::array(z::object([
                ("at", z::string()),
                ("who", z::string().max(200)),
                ("action", z::string().max(60)),
                ("device", z::string().max(400).optional()),
                ("address", z::string().max(64).optional()),
            ]))
            .max(2_000),
        ),
    ])
}

pub fn print_data_schema() -> Schema {
    z::object([
        ("lines", z::array(line_schema()).optional()),
        ("totals", totals_schema().optional()),
        ("signatures", z::record(z::string(), signed_schema()).optional()),
        ("fields", z::record(z::string(), filled_in_schema()).optional()),
        ("certificate", certificate_schema().optional()),
    ])
    .catchall(z::unknown())
}
