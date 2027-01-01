// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_schema::{self as z, Schema};
use serde_json::Value;

use crate::fields::FIELD_TYPES;
use crate::filter::{MONEY_FILTER_VALUE, OPERATORS};
use crate::kinds::KINDS;
use crate::helpers::{NamedBy, model_note, names_id};

pub static STAFF_SEAT_PRICE: LazyLock<Schema> = LazyLock::new(|| {
    z::object([
        ("price", z::object([("amountMicros", z::number().int()), ("currency", z::string().regex("^[A-Z]{3}$", None))])),
        ("interval", z::enumeration(&["month", "year"])),
    ])
    .nullable()
});

pub static ID: LazyLock<Schema> = LazyLock::new(z::uuid);
pub static USER_ID: LazyLock<Schema> = LazyLock::new(|| names_id(NamedBy::Staff));
pub static RECORD_ID: LazyLock<Schema> = LazyLock::new(|| names_id(NamedBy::Record));

pub fn json_param(schema: Schema) -> Schema {
    z::preprocess(
        |value, _| match value {
            Some(Value::String(text)) => Some(serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text))),
            other => other,
        },
        schema,
    )
}

pub fn failed_for() -> Schema {
    z::array(z::object([("reason", z::string()), ("count", z::number().int())])).describe("The commonest reasons they failed for, and how many failed for each.")
}

pub fn list_param(item: Schema) -> Schema {
    z::preprocess(
        |value, _| match value {
            None => None,
            Some(Value::Array(items)) => Some(Value::Array(items)),
            Some(other) => Some(Value::Array(vec![other])),
        },
        z::array(item),
    )
}

pub static LIST_COUNT: LazyLock<Schema> =
    LazyLock::new(|| z::boolean().optional().describe("false answers the page without counting every match; count then holds only this page's rows."));

static CUSTOM_KIND: LazyLock<Schema> = LazyLock::new(|| z::string().regex("^custom:[0-9a-f-]{36}$", None));

fn kinds_where(keep: impl Fn(&crate::kinds::KindSpec) -> bool) -> Vec<String> {
    let names: Vec<String> = KINDS.iter().filter(|(_, spec)| keep(spec)).map(|(name, _)| name.clone()).collect();
    if names.is_empty() {
        panic!("no built-in kind of Record");
    }
    names
}

pub static RECORD_KIND: LazyLock<Schema> = LazyLock::new(|| z::union(vec![z::enumeration(&kinds_where(|_| true)), CUSTOM_KIND.clone()]));
pub static FIELD_RECORD_KIND: LazyLock<Schema> = LazyLock::new(|| z::union(vec![z::enumeration(&kinds_where(|spec| !spec.no_custom_fields)), CUSTOM_KIND.clone()]));

pub static PRINCIPAL_REF: LazyLock<Schema> = LazyLock::new(|| z::object([("kind", z::string()), ("id", z::string())]));
pub static PURPOSE: LazyLock<Schema> = LazyLock::new(|| z::union(vec![z::literal("marketing"), z::string().regex("^informational:[a-z0-9-]+$", None)]));

pub static CONDITION: LazyLock<Schema> = LazyLock::new(|| {
    z::object([("field", model_note(z::string().min(1), "\"*\" with contains looks in every field.")), ("op", z::enumeration(&OPERATORS)), ("value", model_note(z::unknown(), MONEY_FILTER_VALUE).optional())])
});
pub static FILTER: LazyLock<Schema> =
    LazyLock::new(|| z::lazy(|| z::union(vec![CONDITION.clone(), z::object([("all", z::array(FILTER.clone()))]), z::object([("any", z::array(FILTER.clone()))])])));
pub static SORT: LazyLock<Schema> = LazyLock::new(|| z::object([("field", z::string().min(1)), ("direction", z::enumeration(&["asc", "desc"]).default("asc"))]));

pub static OWNER_OUT: LazyLock<Schema> = LazyLock::new(|| z::object([("recordId", ID.clone()), ("ownerId", ID.clone().nullable())]));
pub static FOLLOWERS_OUT: LazyLock<Schema> = LazyLock::new(|| z::object([("recordId", ID.clone()), ("followerIds", z::array(ID.clone()))]));

pub static SMART_LIST: LazyLock<Schema> = LazyLock::new(|| {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("kind", RECORD_KIND.clone()),
        ("ownerId", ID.clone()),
        ("filter", FILTER.clone().nullable()),
        ("columns", z::array(z::string())),
        ("sort", z::array(SORT.clone())),
        ("sharedWith", z::object([("userIds", z::array(ID.clone())), ("subAccount", z::boolean())])),
        ("deletedAt", z::bounded_instant().nullable()),
    ])
});

pub static TAG: LazyLock<Schema> =
    LazyLock::new(|| z::object([("id", ID.clone()), ("name", z::string()), ("color", z::string().nullable()), ("category", z::string().nullable())]));

pub static FIELD_TYPE: LazyLock<Schema> = LazyLock::new(|| z::enumeration(&FIELD_TYPES));
pub static FORMULA: LazyLock<Schema> =
    LazyLock::new(|| z::object([("op", z::enumeration(&["sum", "difference", "days-between"])), ("fieldIds", z::array(ID.clone()).min(2))]));
pub static FIELD_CONDITION: LazyLock<Schema> =
    LazyLock::new(|| z::object([("fieldId", ID.clone()), ("op", z::enumeration(&["is", "not_empty", "more_than"])), ("value", z::unknown().optional())]));

pub static CUSTOM_FIELD: LazyLock<Schema> = LazyLock::new(|| {
    z::object([
        ("id", ID.clone()),
        ("key", z::string()),
        ("kind", RECORD_KIND.clone()),
        ("name", z::string()),
        ("type", FIELD_TYPE.clone()),
        ("folderId", ID.clone()),
        ("required", z::boolean()),
        ("options", z::array(z::string())),
        ("optionImages", z::record(z::string(), z::object([("fileId", ID.clone()), ("url", z::string())]))),
        ("formula", FORMULA.clone().nullable()),
        ("condition", FIELD_CONDITION.clone().nullable()),
        ("formerOptions", z::record(z::string(), z::string()).optional()),
    ])
});

pub static FIELD_FOLDER: LazyLock<Schema> = LazyLock::new(|| {
    z::object([("id", ID.clone()), ("kind", RECORD_KIND.clone()), ("name", z::string()), ("position", z::number().int()), ("isDefault", z::boolean())])
});
