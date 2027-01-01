// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::record::{FILTER, ID, IMPORT_OUTCOME, IMPORT_STATUS, TAG, import_counts};
use madops_base::z::{self, Schema};

pub static SETTINGS: LazyLock<Schema> = LazyLock::new(|| z::object([("autoLink", z::boolean()), ("linkLabelId", ID.clone().nullable())]));

pub fn company_address() -> Schema {
    z::object([
        ("lines", z::array(z::string())),
        ("region", z::string().nullable()),
        ("postalCode", z::string().nullable()),
        ("country", z::string().regex("^[A-Z]{2}$", None).nullable()),
    ])
}

pub static COMPANY: LazyLock<Schema> = LazyLock::new(|| {
    z::object([
        ("id", ID.clone()),
        ("version", z::number().int()),
        ("name", z::string().optional()),
        ("domain", z::string().nullable().optional()),
        ("phone", z::string().regex(r"^\+[1-9]\d{6,14}$", None).nullable().optional()),
        ("email", z::string().nullable().optional()),
        ("city", z::string().nullable().optional()),
        ("address", company_address().nullable().optional()),
        ("taxNumber", z::string().nullable().optional()),
        ("ownerId", ID.clone().nullable()),
        ("followerIds", z::array(ID.clone())),
        ("tags", z::array(TAG.clone())),
        ("fields", z::record(z::string(), z::unknown())),
        ("autoCreated", z::boolean()),
        ("contactCount", z::number().int()),
        ("createdAt", z::bounded_instant()),
        ("deletedAt", z::bounded_instant().nullable()),
    ])
});

pub fn values() -> Vec<(&'static str, Schema)> {
    vec![
        ("domain", z::string().max(2048).optional().describe(r#"A domain or a website: "https://www.Northwind.example/" is stored as "northwind.example"."#)),
        ("phone", z::string().max(40).optional().describe("Stored in E.164.")),
        ("email", z::string().max(320).optional()),
        ("city", z::string().max(200).optional()),
        (
            "address",
            z::object([
                ("lines", z::array(z::string().max(300)).max(5).optional()),
                ("region", z::string().max(200).nullable().optional().describe("The state, province or county, such as OH. Give it whenever it is known: sales tax goes by it.")),
                ("postalCode", z::string().max(40).nullable().optional()),
                ("country", z::string().nullable().optional().describe("Two-letter country code, such as FR.")),
            ])
            .optional(),
        ),
        ("taxNumber", z::string().max(60).optional().describe("Its VAT number, NIF, EIN or ABN, printed on its invoices as typed.")),
        ("fields", z::record(z::string(), z::unknown()).optional().describe("Custom field values by key.")),
    ]
}

pub static COMPANY_PAIR: LazyLock<Schema> = LazyLock::new(|| {
    z::object([
        ("id", ID.clone()),
        ("companyIds", z::tuple(vec![ID.clone(), ID.clone()])),
        ("reasons", z::array(z::object([("field", z::enumeration(&["phone", "email-domain", "name"])), ("value", z::string())]))),
        ("score", z::number()),
    ])
});

pub static IMPORT_JOB: LazyLock<Schema> = LazyLock::new(|| {
    let mut fields: Vec<(&str, Schema)> = vec![("id", ID.clone()), ("status", IMPORT_STATUS.clone())];
    fields.extend(import_counts());
    fields.push(("rejectedFileId", ID.clone().nullable()));
    fields.push(("undone", z::boolean()));
    fields.push((
        "results",
        z::array(z::object([
            ("row", z::number().int()),
            ("outcome", IMPORT_OUTCOME.clone()),
            ("companyId", ID.clone().nullable()),
            ("reason", z::string().nullable()),
            ("warnings", z::array(z::string()).optional()),
        ]))
        .optional(),
    ));
    z::object(fields)
});

pub static EXPORT_JOB: LazyLock<Schema> =
    LazyLock::new(|| z::object([("id", ID.clone()), ("status", z::enumeration(&["queued", "running", "finished"])), ("count", z::number().int()), ("fileId", ID.clone().nullable())]));

pub static SELECTION: LazyLock<Schema> = LazyLock::new(|| z::union(vec![z::object([("ids", z::array(ID.clone()).max(100_000))]), z::object([("filter", FILTER.clone())])]));
