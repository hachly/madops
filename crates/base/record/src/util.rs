// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::future::Future;

use madops_base_core::context::{ChangeLine, Ctx, NestedCallOptions};
use madops_base_core::db::{Db, Param, Row};
use madops_base_core::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base_core::json::{JsonObject, iso_ms, parse_instant_ms};
use madops_base_core::tenant::{PrincipalKind, TenantContext, acting_user_of};
use madops_base_core::tool::CopyRule;
use madops_base_shared::phone::display_phones;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

pub use madops_base_kit::AGENT_BULK_LIMIT;
pub use madops_base_core::context::kept;

pub const PRINCIPALS: [PrincipalKind; 6] =
    [PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::Workflow, PrincipalKind::App];

pub const AGENT_PRINCIPALS: [PrincipalKind; 7] = [
    PrincipalKind::User,
    PrincipalKind::ConnectedAssistant,
    PrincipalKind::InAppAssistant,
    PrincipalKind::Routine,
    PrincipalKind::Workflow,
    PrincipalKind::App,
    PrincipalKind::LiveAiAgent,
];

pub fn record_data() -> CopyRule {
    CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("Record data, not configuration.") }
}

pub fn configuration() -> CopyRule {
    CopyRule { snapshots: "copy", shared_items: "link", reason: None }
}

pub const EXAMPLE_ID: &str = "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b";

pub fn not_found() -> ToolError {
    ToolError::new(ErrorCode::NotFound, "Not found.")
}

pub fn forbidden(message: impl Into<String>, next: Option<&str>) -> ToolError {
    let error = ToolError::new(ErrorCode::Forbidden, message);
    match next {
        Some(next) => error.with_next(next),
        None => error,
    }
}

pub fn invalid(path: impl Into<String>, message: impl Into<String>) -> ToolError {
    let message = message.into();
    ToolError::new(ErrorCode::InvalidInput, message.clone()).with_fields(vec![FieldProblem::new(path, message)])
}

pub fn db_of(ctx: &Ctx) -> Result<&Db, Error> {
    ctx.db.as_ref().ok_or_else(|| Error::other("Records tools run on the database; give the runtime one."))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub sub_account_id: String,
    pub account_id: String,
}

impl Place {
    pub fn sub_account(&self) -> Option<&str> {
        (!self.sub_account_id.is_empty()).then_some(&self.sub_account_id)
    }

    pub fn new(sub_account_id: impl Into<String>, account_id: impl Into<String>) -> Self {
        Self { sub_account_id: sub_account_id.into(), account_id: account_id.into() }
    }
}

pub fn place_of(tenant: &TenantContext) -> Result<Place, ToolError> {
    match &tenant.sub_account_id {
        Some(sub) => Ok(Place { sub_account_id: sub.clone(), account_id: tenant.account_id.clone() }),
        None => Err(ToolError::new(ErrorCode::InvalidInput, "Records live in a Sub-account; choose one.")),
    }
}

pub async fn rows(db: &Db, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
    Ok(db.query(sql, params).await?)
}

pub async fn one(db: &Db, sql: &str, params: &[Param]) -> Result<Option<Row>, Error> {
    Ok(db.query(sql, params).await?.into_iter().next())
}

pub fn text(value: impl Into<String>) -> Param {
    Param::Text(value.into())
}

pub fn opt_text(value: Option<impl Into<String>>) -> Param {
    match value {
        Some(v) => Param::Text(v.into()),
        None => Param::Null,
    }
}

pub async fn lock_key(db: &Db, parts: &[&str]) -> Result<(), Error> {
    db.query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", &[text(parts.join(":"))]).await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContactValueKind {
    Email,
    Phone,
    Handle,
}

impl ContactValueKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Phone => "phone",
            Self::Handle => "handle",
        }
    }
}

const MANY_VALUES: usize = 20;

pub async fn lock_contact_values(db: &Db, place: &Place, values: &[(ContactValueKind, String)]) -> Result<(), Error> {
    let mut keys: Vec<String> = Vec::new();
    for (kind, value) in values {
        let key = format!("{}:{}", kind.as_str(), value);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.sort_by(|a, b| madops_base_shared::js::cmp16(a, b));
    if keys.is_empty() {
        return Ok(());
    }
    if keys.len() > MANY_VALUES {
        return lock_all_contact_values(db, place).await;
    }
    db.query("SELECT pg_advisory_xact_lock_shared(hashtextextended('contact-values:' || $1, 0))", &[text(&place.sub_account_id)]).await?;
    db.query(
        "SELECT count(pg_advisory_xact_lock(hashtextextended('contact-value:' || $1 || ':' || k, 0))) FROM unnest($2::text[]) AS x(k)",
        &[text(&place.sub_account_id), Param::array(&keys)],
    )
    .await?;
    Ok(())
}

pub async fn lock_all_contact_values(db: &Db, place: &Place) -> Result<(), Error> {
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('contact-values:' || $1, 0))", &[text(&place.sub_account_id)]).await?;
    Ok(())
}

pub async fn refresh_statistics(db: &Db, tables: &[String]) -> Result<(), Error> {
    if !tables.is_empty() {
        db.query("SELECT tenancy.refresh_statistics($1::text[])", &[Param::array(tables)]).await?;
    }
    Ok(())
}

pub fn contact_display_name(contact: &Value) -> String {
    let part = |key: &str| contact.get(key).and_then(Value::as_str);
    let name = [part("firstName"), part("lastName")]
        .into_iter()
        .flatten()
        .filter(|p| !madops_base_shared::js::trim(p).is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if !name.is_empty() {
        return name;
    }
    let username = || contact.get("handles")?.as_array()?.iter().find_map(|h| h.get("username")?.as_str());
    part("email").filter(|v| !v.is_empty()).or_else(|| part("phone").filter(|v| !v.is_empty())).map(display_phones).or_else(|| username().map(str::to_owned)).unwrap_or_default()
}

pub fn acting_user(tenant: &TenantContext) -> Option<String> {
    acting_user_of(&tenant.principal).map(str::to_owned)
}

pub fn principal_ref(tenant: &TenantContext) -> Value {
    json!({ "kind": tenant.principal.kind.as_str(), "id": tenant.principal.id })
}

pub fn json_object(value: &Value) -> JsonObject {
    match value {
        Value::Object(map) => map.clone(),
        _ => JsonObject::new(),
    }
}

pub const RELATION_KEY: &str = "$relation";

pub fn row_snapshot(relation: &str, value: &JsonObject) -> JsonObject {
    let mut out = value.clone();
    out.insert(RELATION_KEY.to_owned(), Value::String(relation.to_owned()));
    out
}

pub fn table_relation(table: &str) -> String {
    if table.contains('.') { table.to_owned() } else { format!("public.{table}") }
}

pub fn is_secret_marker(value: &Value) -> bool {
    matches!(value, Value::Object(map) if map.get("$secret") == Some(&Value::Bool(true)))
}

pub fn without_secrets(state: &JsonObject) -> JsonObject {
    state.iter().filter(|(_, v)| !is_secret_marker(v)).map(|(k, v)| (k.clone(), v.clone())).collect()
}

pub fn changed(ctx: &Ctx, record_kind: &str, record_id: &str, before: Option<(&Value, i64)>, after: (&Value, i64)) {
    ctx.activity.change(ChangeLine::new(
        record_kind,
        record_id,
        before.map(|(value, _)| json_object(value)),
        Some(json_object(after.0)),
        before.map(|(_, version)| version),
        after.1,
    ));
}

pub fn slug(name: &str) -> String {
    let lowered = madops_base_shared::js::to_lower(name);
    let folded: String = lowered.nfkd().filter(|c| !('\u{0300}'..='\u{036f}').contains(c)).collect();
    let mut out = String::new();
    let mut dash = false;
    for c in folded.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    let out = out.strip_prefix('-').unwrap_or(&out);
    out.strip_suffix('-').unwrap_or(out).to_owned()
}

pub fn derived_id(parts: &[&str]) -> String {
    let digest = Sha256::digest(parts.join("\n").as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let nibble = u8::from_str_radix(&hex[16..17], 16).unwrap_or(0);
    let variant = format!("{:x}", (nibble & 0x3) | 0x8);
    format!("{}-{}-8{}-{}{}-{}", &hex[0..8], &hex[8..12], &hex[13..16], variant, &hex[17..20], &hex[20..32])
}

pub fn iso(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(parse_instant_ms(text).map_or_else(|| text.clone(), iso_ms)),
        _ => None,
    }
}

pub fn iso_of(value: &Value, column: &str) -> Result<String, Error> {
    iso(value).ok_or_else(|| Error::other(format!("a row without its {column}")))
}

pub fn row_iso(row: &Row, column: &str) -> Option<String> {
    iso(&row.value(column))
}

pub fn row_version(row: &Row, column: &str) -> i64 {
    match row.value(column) {
        Value::String(s) => s.parse::<f64>().map_or(0, |n| n as i64),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        _ => 0,
    }
}

pub fn plural(n: i64, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

pub fn escape_like(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomKind {
    User,
    Contact,
}

impl RoomKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Contact => "contact",
        }
    }
}

pub async fn lock_room(db: &Db, sub_account_id: &str, kind: RoomKind) -> Result<(), Error> {
    lock_key(db, &["plan-room", sub_account_id, kind.as_str()]).await
}

pub const PLAN_ROOM_CHECK: &str = "client-plans.room.check";

#[derive(Clone, Debug, PartialEq)]
pub struct PlanRoom {
    pub left: Option<i64>,
    pub over_limit: bool,
    pub message: String,
    pub seat_price: Option<Value>,
}

impl PlanRoom {
    pub fn to_json(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert("left".into(), self.left.map_or(Value::Null, Value::from));
        if self.over_limit {
            out.insert("overLimit".into(), Value::Bool(true));
        }
        out.insert("message".into(), Value::String(self.message.clone()));
        out.insert("seatPrice".into(), self.seat_price.clone().unwrap_or(Value::Null));
        Value::Object(out)
    }
}

fn whole(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    value.as_i64().or_else(|| value.as_f64().map(|f| f as i64))
}

pub async fn plan_room(ctx: &Ctx, kind: RoomKind, sub_account_id: Option<&str>) -> Result<PlanRoom, Error> {
    let input = json!({ "kind": kind.as_str() });
    let room = match sub_account_id {
        None => ctx.tools().call(PLAN_ROOM_CHECK, input).await?,
        Some(id) => ctx.tools().call_with(PLAN_ROOM_CHECK, input, NestedCallOptions { sub_account_id: Some(id.to_owned()), ..Default::default() }).await?,
    };
    let answer = match room.into_result() {
        Ok(data) => data,
        Err(error) if error.code == ErrorCode::UnknownTool => return Ok(PlanRoom { left: None, over_limit: false, message: String::new(), seat_price: None }),
        Err(error) => return Err(error.into()),
    };
    Ok(PlanRoom {
        left: whole(answer.get("left")),
        over_limit: answer.get("overLimit").is_some_and(|v| crate::helpers::truthy(v)),
        message: answer.get("message").and_then(Value::as_str).map_or_else(|| "The Sub-account's plan has no room for one more.".to_owned(), str::to_owned),
        seat_price: answer.get("seatPrice").filter(|v| !v.is_null()).cloned(),
    })
}

pub const PLAN_SEAT_ADD: &str = "client-plans.seats.add";

pub async fn plan_seat_add(ctx: &Ctx, expected_seat_price: Option<&Value>) -> Result<Option<i64>, Error> {
    let input = match expected_seat_price {
        None => json!({}),
        Some(price) => json!({ "expectedSeatPrice": price }),
    };
    match ctx.tools().call(PLAN_SEAT_ADD, input).await?.into_result() {
        Ok(data) => Ok(whole(data.get("seats"))),
        Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::UnknownTool) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub async fn require_plan_room(ctx: &Ctx, kind: RoomKind, path: &str) -> Result<(), Error> {
    let room = plan_room(ctx, kind, None).await?;
    if room.left.is_some_and(|left| left <= 0) {
        return Err(invalid(path, room.message).into());
    }
    Ok(())
}

pub const ACCOUNT_PLAN_LIMIT: &str = "billing.limits.check";

const UPGRADE: &str = "Upgrade the Plan in Settings › Billing (billing.plans.list, then billing.plan.change).";

#[derive(Clone, Debug, PartialEq)]
pub struct AccountPlanLimit {
    pub limit: Option<i64>,
    pub message: String,
}

pub async fn account_plan_limit(ctx: &Ctx, limit: &str) -> Result<AccountPlanLimit, Error> {
    match ctx.tools().call(ACCOUNT_PLAN_LIMIT, json!({ "limit": limit })).await?.into_result() {
        Ok(answer) => Ok(AccountPlanLimit {
            limit: whole(answer.get("limit")),
            message: answer.get("message").and_then(Value::as_str).map_or_else(|| "The Account's Plan has no room for one more.".to_owned(), str::to_owned),
        }),
        Err(error) if error.code == ErrorCode::UnknownTool => Ok(AccountPlanLimit { limit: None, message: String::new() }),
        Err(error) => Err(error.into()),
    }
}

pub fn account_plan_refusal(path: &str, message: &str) -> ToolError {
    ToolError::new(ErrorCode::InvalidInput, message).with_fields(vec![FieldProblem::new(path, message)]).with_next(UPGRADE)
}

pub async fn require_account_plan_room<F, Fut>(ctx: &Ctx, limit: &str, path: &str, count: F) -> Result<(), Error>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<i64, Error>>,
{
    let found = account_plan_limit(ctx, limit).await?;
    let Some(most) = found.limit else { return Ok(()) };
    if most > 0 {
        let sub = ctx.tenant.sub_account_id.clone().unwrap_or_else(|| "account".to_owned());
        lock_key(db_of(ctx)?, &["plan-limit", &ctx.tenant.account_id, &sub, limit]).await?;
        if count().await? < most {
            return Ok(());
        }
    }
    Err(account_plan_refusal(path, &found.message).into())
}

pub async fn maker_of(db: &Db, place: &Place, record_kind: &str, record_id: &str) -> Result<Value, Error> {
    let row = db
        .query_opt(
            "SELECT e.principal_kind, e.principal_id FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
              WHERE l.account_id = $1 AND l.sub_account_id = $2 AND l.record_kind = $3 AND l.record_id = $4 AND l.version_before IS NULL LIMIT 1",
            &[Param::from(place.account_id.as_str()), Param::from(place.sub_account_id.as_str()), Param::from(record_kind), Param::from(record_id)],
        )
        .await?;
    Ok(row.map_or(Value::Null, |r| json!({ "kind": r.string("principal_kind"), "id": r.string("principal_id") })))
}

pub async fn require_account_plan_feature(ctx: &Ctx, feature: &str, path: &str) -> Result<(), Error> {
    let found = account_plan_limit(ctx, feature).await?;
    if found.limit.is_some() {
        return Err(account_plan_refusal(path, &found.message).into());
    }
    Ok(())
}

pub async fn refuse_undo_past_account_plan<F, Fut>(ctx: &Ctx, account_id: &str, sub_account_id: Option<&str>, limit: &str, back: i64, count: F) -> Result<(), Error>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<i64, Error>>,
{
    if back == 0 {
        return Ok(());
    }
    let found = account_plan_limit(ctx, limit).await?;
    let Some(most) = found.limit else { return Ok(()) };
    lock_key(db_of(ctx)?, &["plan-limit", account_id, sub_account_id.unwrap_or("account"), limit]).await?;
    if count().await? <= most {
        return Ok(());
    }
    Err(account_plan_refusal("id", &format!("{} Nothing was undone.", found.message)).into())
}

pub fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}
