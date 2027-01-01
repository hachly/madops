// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::bearer::{hide_secrets, hide_secrets_in};
use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::Error;
use madops_base_core::json::{JsonObject, iso_ms};
use madops_base_schema as z;
use serde_json::{Map, Value, json};

use super::source::Shown;

pub const APPROVAL_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
pub const APPROVAL_KIND: &str = "approval";
pub const APPROVAL_WORK_KIND: &str = "approval-work";
pub const APPROVAL_DECIDED: &str = "approvals.decided";
pub const STATUSES: [&str; 6] = ["waiting", "approved", "rejected", "used", "expired", "withdrawn"];

pub(crate) const COLUMNS: &str = "account_id, sub_account_id, id, principal_kind, principal_id, on_behalf_of, through, surface, tool, module, action,
  action_class, input, input_hash, sensitive, record_count, amount_micros, currency, cost_description, covers, reason, status,
  created_at, expires_at, decided_by, decided_at, decision_reason, used_at, used_by_operation, rights, version";

fn amount() -> z::Schema {
    z::object([("amountMicros", z::number().int()), ("currency", z::string()), ("description", z::string())])
}

pub fn details_schema() -> z::Schema {
    let edit = z::object([
        ("path", z::array(z::string()).min(1).max(2)),
        ("kind", z::enumeration(&["text", "long-text", "number", "money", "time", "date", "yes-no", "choice", "list"])),
        ("options", z::array(z::object([("value", z::string()), ("label", z::string())])).optional()),
        ("unit", z::string().optional()),
    ]);
    z::array(z::object([("label", z::string()), ("value", z::string()), ("edit", edit.nullable())]))
}

pub fn approval_schema() -> z::Schema {
    z::object([
        ("id", z::uuid()),
        ("status", z::enumeration(&STATUSES)),
        ("tool", z::string()),
        ("count", z::number().int().nullable()),
        ("subAccountId", z::uuid().nullable()),
        ("requestedBy", z::object([("kind", z::string()), ("id", z::string())])),
        ("onBehalfOf", z::string().nullable()),
        ("through", z::string().nullable()),
        ("input", z::unknown()),
        ("inputHidden", z::boolean()),
        ("summary", z::string()),
        ("reason", z::string()),
        ("amount", amount().nullable()),
        ("covers", z::object([("tool", z::string()), ("amount", amount().nullable())]).nullable()),
        ("createdAt", z::bounded_instant()),
        ("expiresAt", z::bounded_instant()),
        ("decidedBy", z::string().nullable()),
        ("decidedAt", z::bounded_instant().nullable()),
        ("decisionReason", z::string().nullable()),
        ("usedAt", z::bounded_instant().nullable()),
        ("requester", z::object([("assistant", z::string().nullable()), ("person", z::string().nullable())]).nullable().optional()),
        ("decider", z::string().nullable().optional()),
        ("button", z::string().optional()),
        ("note", z::string().nullable().optional()),
        ("details", details_schema().optional()),
        (
            "selection",
            z::object([
                ("action", z::string().nullable()),
                ("count", z::number().int()),
                ("records", z::array(z::object([("id", z::uuid()), ("kind", z::string()), ("name", z::string())]))),
            ])
            .nullable()
            .optional(),
        ),
    ])
}

#[derive(Clone, Debug, PartialEq)]
pub struct ApprovalRow {
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub id: String,
    pub principal_kind: String,
    pub principal_id: String,
    pub on_behalf_of: Option<String>,
    pub through: Option<String>,
    pub surface: String,
    pub tool: String,
    pub module: String,
    pub action: String,
    pub action_class: String,
    pub input: Value,
    pub input_hash: String,
    pub sensitive: bool,
    pub record_count: Option<i64>,
    pub amount_micros: Option<String>,
    pub currency: Option<String>,
    pub cost_description: Option<String>,
    pub covers: Value,
    pub reason: String,
    pub status: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub decided_by: Option<String>,
    pub decided_at: Option<i64>,
    pub decision_reason: Option<String>,
    pub used_at: Option<i64>,
    pub used_by_operation: Option<String>,
    pub rights: Value,
    pub version: String,
}

impl ApprovalRow {
    pub fn from_row(row: &Row) -> Self {
        Self {
            account_id: row.string("account_id"),
            sub_account_id: row.str("sub_account_id"),
            id: row.string("id"),
            principal_kind: row.string("principal_kind"),
            principal_id: row.string("principal_id"),
            on_behalf_of: row.str("on_behalf_of"),
            through: row.str("through"),
            surface: row.string("surface"),
            tool: row.string("tool"),
            module: row.string("module"),
            action: row.string("action"),
            action_class: row.string("action_class"),
            input: row.value("input"),
            input_hash: row.string("input_hash"),
            sensitive: row.bool("sensitive").unwrap_or(false),
            record_count: row.i64("record_count"),
            amount_micros: row.str("amount_micros"),
            currency: row.str("currency"),
            cost_description: row.str("cost_description"),
            covers: row.value("covers"),
            reason: row.string("reason"),
            status: row.string("status"),
            created_at: row.ms("created_at").unwrap_or(0),
            expires_at: row.ms("expires_at").unwrap_or(0),
            decided_by: row.str("decided_by"),
            decided_at: row.ms("decided_at"),
            decision_reason: row.str("decision_reason"),
            used_at: row.ms("used_at"),
            used_by_operation: row.str("used_by_operation"),
            rights: row.value("rights"),
            version: row.string("version"),
        }
    }

    pub fn amount_number(&self) -> Option<f64> {
        self.amount_micros.as_deref().map(|m| m.parse::<f64>().unwrap_or(f64::NAN))
    }

    pub fn version_number(&self) -> i64 {
        self.version.parse::<i64>().unwrap_or(0)
    }
}

pub fn status_of(row: &ApprovalRow, now: i64) -> String {
    if (row.status == "waiting" || row.status == "approved") && row.expires_at <= now {
        return "expired".to_owned();
    }
    row.status.clone()
}

pub fn summary_of(tool: &str, count: Option<i64>) -> String {
    let words = tool.split('.').collect::<Vec<_>>().join(" ").replace('-', " ");
    let counted = match count {
        None => String::new(),
        Some(n) => format!(" on {n} {}", if n == 1 { "Record" } else { "Records" }),
    };
    format!("Call {tool} ({words}){counted}.")
}

fn number(n: f64) -> Value {
    madops_base_core::json::num(n)
}

pub fn to_approval(row: &ApprovalRow, now: i64, shown: &Shown) -> JsonObject {
    let amount = match (&row.amount_micros, &row.currency) {
        (Some(_), Some(currency)) => json!({ "amountMicros": number(row.amount_number().unwrap_or(f64::NAN)), "currency": currency, "description": row.cost_description.clone().unwrap_or_default() }),
        _ => Value::Null,
    };
    let covers = match &row.covers {
        Value::Null => Value::Null,
        held => json!({ "tool": held.get("tool").cloned().unwrap_or(Value::Null), "amount": held.get("costEstimate").cloned().unwrap_or(Value::Null) }),
    };
    let mut out = Map::new();
    out.insert("id".into(), json!(row.id));
    out.insert("status".into(), json!(status_of(row, now)));
    out.insert("tool".into(), json!(row.tool));
    out.insert("count".into(), row.record_count.map_or(Value::Null, Value::from));
    out.insert("subAccountId".into(), json!(row.sub_account_id));
    out.insert("requestedBy".into(), json!({ "kind": row.principal_kind, "id": row.principal_id }));
    out.insert("onBehalfOf".into(), json!(row.on_behalf_of));
    out.insert("through".into(), json!(row.through));
    out.insert("input".into(), hide_secrets_in(&shown(&row.tool, &row.input)));
    out.insert("inputHidden".into(), Value::Bool(false));
    out.insert("summary".into(), json!(summary_of(&row.tool, row.record_count)));
    out.insert("reason".into(), json!(hide_secrets(&row.reason)));
    out.insert("amount".into(), amount);
    out.insert("covers".into(), covers);
    out.insert("createdAt".into(), json!(iso_ms(row.created_at)));
    out.insert("expiresAt".into(), json!(iso_ms(row.expires_at)));
    out.insert("decidedBy".into(), json!(row.decided_by));
    out.insert("decidedAt".into(), row.decided_at.map_or(Value::Null, |at| json!(iso_ms(at))));
    out.insert("decisionReason".into(), json!(row.decision_reason));
    out.insert("usedAt".into(), row.used_at.map_or(Value::Null, |at| json!(iso_ms(at))));
    out
}

pub fn as_record(row: &ApprovalRow, shown: &Shown) -> JsonObject {
    to_approval(row, row.created_at, shown)
}

pub(crate) fn is_uuid_text(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { *b == b'-' } else { b.is_ascii_hexdigit() })
}

pub async fn find_approval(db: &Db, account_id: &str, id: &str, lock: bool) -> Result<Option<ApprovalRow>, Error> {
    if !is_uuid_text(id) {
        return Ok(None);
    }
    let sql = format!("SELECT {COLUMNS} FROM approvals WHERE account_id = $1 AND id = $2{}", if lock { " FOR UPDATE" } else { "" });
    let found = db.query_opt(&sql, &[Param::from(account_id), Param::from(id)]).await?;
    Ok(found.as_ref().map(ApprovalRow::from_row))
}
