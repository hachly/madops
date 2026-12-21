// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base_core::context::{Activity, BusinessEventInput, Place};
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_schema::{self as z, MAX_SAFE_INTEGER};
use serde_json::Value;

pub const USAGE_RECORDED: &str = "usage.recorded";
pub const USAGE_SCHEMA_VERSION: i64 = 1;

const KEY_PATTERN: &str = r"^[a-z][a-z0-9-]*:\S{1,200}$";
const KEY_MESSAGE: &str = "starts with the module name and a colon, with no spaces";

pub fn usage_record() -> z::Schema {
    static SCHEMA: LazyLock<z::Schema> = LazyLock::new(usage_schema);
    SCHEMA.clone()
}

fn usage_schema() -> z::Schema {
    let count = || z::number().int().min(0).max(MAX_SAFE_INTEGER);
    z::object([
        ("key", z::string().regex(KEY_PATTERN, Some(KEY_MESSAGE))),
        ("item", z::string().regex(r"^[a-z0-9][a-z0-9.-]{0,63}$", None)),
        ("quantity", count()),
        ("quantityOut", count().optional()),
        ("quantityCached", count().optional()),
        ("direction", z::enumeration(&["outbound", "inbound"]).optional()),
        ("reservationId", z::uuid().optional()),
        ("provider", z::string().min(1).max(64).optional()),
        ("providerRef", z::string().min(1).max(200).optional()),
        ("happenedAt", z::bounded_offset_instant().optional()),
        ("serviceLocation", z::string().min(1).max(64).optional()),
        ("jurisdiction", z::string().min(1).max(64).optional()),
        ("ownAccount", z::literal(true).optional()),
        ("replaces", z::string().regex(KEY_PATTERN, Some(KEY_MESSAGE)).optional()),
    ])
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageWhere {
    pub sub_account_id: Option<String>,
    pub record_kind: Option<String>,
    pub record_id: Option<String>,
}

pub fn record_usage(activity: &Activity, usage: &Value, at: UsageWhere) -> Result<(), Error> {
    let parsed = usage_record().parse(usage).map_err(|issues| {
        let said: Vec<String> = issues.iter().map(|issue| format!("{} {}", issue.path_text(), issue.message)).collect();
        Error::from(ToolError::new(ErrorCode::Internal, format!("Usage for the Wallet does not fit its shape: {}", said.join("; "))))
    })?;
    let Value::Object(data) = parsed else { return Err(Error::other("usage parsed to no object")) };
    // Earlier Wallet followers cannot price Neon or subtract cached input.
    let event = if data["item"] == "ai.neon" || data.contains_key("quantityCached") {
        madops_base_core::outbox::TOKEN_USAGE_RECORDED
    } else {
        USAGE_RECORDED
    };
    activity.event(BusinessEventInput {
        schema_version: USAGE_SCHEMA_VERSION,
        sub_account: at.sub_account_id.map_or(Place::Unset, Place::SubAccount),
        record_kind: at.record_kind,
        record_id: at.record_id,
        ..BusinessEventInput::new(event, data)
    });
    Ok(())
}
