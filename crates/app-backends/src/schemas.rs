// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::record::schemas::ID;
use madops_base::z::{self, Schema};
use regex::Regex;

pub const ACCESS_RULES: [&str; 4] = ["anyone", "app-users", "own-row", "staff"];

pub const FIELD_TYPES: [&str; 6] = ["text", "number", "boolean", "date", "datetime", "json"];

pub static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_-]{0,62}$").expect("a fixed pattern"));

pub const RESERVED_FIELDS: [&str; 6] = ["id", "ownerid", "owner_id", "createdat", "created_at", "table"];

pub fn id() -> Schema {
    ID.clone()
}

pub fn instant() -> Schema {
    z::bounded_instant()
}

pub fn page_input() -> [(&'static str, Schema); 2] {
    [("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1).max(200).optional())]
}

fn field_spec() -> Schema {
    z::object([("name", z::string()), ("type", z::string())])
}

pub fn backend_table() -> Schema {
    z::object([("name", z::string()), ("fields", z::array(field_spec())), ("access", z::enumeration(&ACCESS_RULES)), ("rows", z::number().int())])
}

fn function_copy() -> Schema {
    z::object([("version", z::number().int()), ("hosts", z::array(z::string())), ("deployedAt", instant()), ("source", z::string())])
}

fn backend_function() -> Schema {
    z::object([("name", z::string()), ("preview", function_copy().nullable()), ("live", function_copy().nullable())])
}

pub fn backend() -> Schema {
    z::object([
        ("projectId", id()),
        ("appId", id().nullable()),
        ("portalId", id().nullable()),
        ("linkToContacts", z::boolean()),
        ("tables", z::array(backend_table())),
        ("functions", z::array(backend_function())),
    ])
}

pub fn row() -> Schema {
    z::object([("id", id()), ("table", z::string()), ("values", z::record(z::string(), z::unknown())), ("ownerId", id().nullable()), ("createdAt", instant())])
}

pub fn app_user() -> Schema {
    z::object([("id", id()), ("email", z::string()), ("confirmed", z::boolean()), ("contactId", id().nullable()), ("createdAt", instant())])
}

pub fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", z::literal("USD"))])
}
