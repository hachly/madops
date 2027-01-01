// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::record::{Place, db_of};
use madops_base::seams::engine::{ScheduledEventInput, schedule_event};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::common::{invalid, payable_on, settings_of};
use crate::util::{get, ms_of, s};

pub const MANUAL_METHODS: [&str; 3] = ["cash", "check", "bank-transfer"];

pub const RECORDED_METHODS: [&str; 5] = ["cash", "card-in-person", "check", "bank-transfer", "other"];
pub const METHOD_NAME_MAX: usize = 40;

pub fn recorded_method() -> Schema {
    z::enumeration(&RECORDED_METHODS)
}

pub fn method_name() -> Schema {
    z::string().trim().min(1).max(METHOD_NAME_MAX as f64)
}

pub fn method_name_input() -> Schema {
    method_name().optional().describe("With method other: one of the business's own names (ownNames of payments.manual-methods.get).")
}

pub fn own_names_in(stored: &Value) -> Vec<String> {
    stored.as_array().map(|list| list.iter().filter(|m| s(m, "method").as_deref() == Some("other")).filter_map(|m| s(m, "name")).collect()).unwrap_or_default()
}

pub async fn named_method(db: &Db, place: &Place, input: &Value) -> Result<Option<String>, Error> {
    let Some(given) = s(input, "methodName") else { return Ok(None) };
    if s(input, "method").as_deref() != Some("other") {
        return Err(invalid("methodName", "Give methodName with method other.").into());
    }
    let own = own_names_in(get(&settings_of(db, place, false).await?, "manual_methods"));
    match own.iter().find(|name| name.to_lowercase() == given.to_lowercase()) {
        Some(name) => Ok(Some(name.clone())),
        None => {
            let list = if own.is_empty() { "none yet".to_owned() } else { own.join(", ") };
            Err(invalid("methodName", format!("{given} is not one of this business's own ways to pay ({list}). payments.manual-methods.update adds it.")).into())
        }
    }
}

pub fn manual_method_kind() -> Schema {
    z::enumeration(&MANUAL_METHODS)
}

pub fn offered_manual_method() -> Schema {
    z::object([("method", manual_method_kind()), ("instructions", z::string())])
}

pub fn is_manual_method(method: &str) -> bool {
    MANUAL_METHODS.contains(&method)
}

pub fn manual_methods_in(stored: &Value) -> Vec<Value> {
    let list: Vec<&Value> = stored.as_array().map(|l| l.iter().filter(|m| m.is_object()).collect()).unwrap_or_default();
    MANUAL_METHODS
        .iter()
        .map(|method| {
            let found = list.iter().find(|m| m.get("method").and_then(Value::as_str) == Some(method));
            let instructions = found.and_then(|f| f.get("instructions")).and_then(Value::as_str).unwrap_or("");
            json!({ "method": method, "on": found.and_then(|f| f.get("on")).and_then(Value::as_bool) == Some(true), "instructions": instructions })
        })
        .collect()
}

pub async fn manual_methods(db: &Db, place: &Place, lock: bool) -> Result<Vec<Value>, Error> {
    let settings = settings_of(db, place, lock).await?;
    Ok(manual_methods_in(get(&settings, "manual_methods")))
}

pub async fn offered_manual_methods(db: &Db, place: &Place) -> Result<Vec<Value>, Error> {
    Ok(manual_methods(db, place, false)
        .await?
        .into_iter()
        .filter(|m| m.get("on").and_then(Value::as_bool) == Some(true))
        .map(|m| json!({ "method": m["method"], "instructions": m["instructions"] }))
        .collect())
}

pub async fn payable_on_or_by_hand(db: &Db, place: &Place, account: Option<Value>, path: &str) -> Result<Option<Value>, Error> {
    let by_hand = account.is_none() && !offered_manual_methods(db, place).await?.is_empty();
    Ok(payable_on(account, path, Some(by_hand))?)
}

pub fn awaits_by_hand(p: &Value) -> bool {
    s(p, "status").as_deref() == Some("processing")
        && p.get("payment_account_id").is_none_or(Value::is_null)
        && p.get("provider_key").is_none_or(Value::is_null)
        && p.get("provider_payment_id").is_none_or(Value::is_null)
        && s(p, "method").is_some_and(|m| is_manual_method(&m))
}

pub const AWAITS_BY_HAND_SQL: &str = "p.status = 'processing' AND p.payment_account_id IS NULL AND p.provider_key IS NULL AND p.provider_payment_id IS NULL AND p.method IN ('cash', 'check', 'bank-transfer')";

pub fn checkout_status_sql() -> String {
    format!(
        "CASE WHEN c.status IN ('paid', 'recovered') AND EXISTS (SELECT 1 FROM payments.payments p
   WHERE p.sub_account_id = c.sub_account_id AND p.account_id = c.account_id AND p.id = c.payment_id AND p.deleted_at IS NULL AND {AWAITS_BY_HAND_SQL}) THEN 'awaiting-payment' ELSE c.status END"
    )
}

pub const RELEASE_TOOL: &str = "payments.orders.release-unpaid";
pub const RELEASE_EVENT: &str = "payments.order-unpaid-due";
pub const RELEASE_DAYS_DEFAULT: i64 = 7;
pub const RELEASE_DAYS_MAX: i64 = 365;
pub const DAY_MS: i64 = 86_400_000;

pub fn release_key(order_id: &str) -> String {
    format!("payments.order-release:{order_id}")
}

pub fn release_days_in(settings: &Value) -> i64 {
    match settings.get("manual_release_days") {
        Some(Value::Number(n)) => match n.as_i64() {
            Some(days) if n.as_f64().is_some_and(|f| f.fract() == 0.0) && (1..=RELEASE_DAYS_MAX).contains(&days) => days,
            _ => RELEASE_DAYS_DEFAULT,
        },
        _ => RELEASE_DAYS_DEFAULT,
    }
}

pub fn release_at(since: &Value, days: i64) -> i64 {
    ms_of(since).unwrap_or(0) + days * DAY_MS
}

pub async fn keep_release(ctx: &Ctx, order_id: &str, at: i64) -> Result<(), Error> {
    let mut data = serde_json::Map::new();
    data.insert("orderId".into(), json!(order_id));
    schedule_event(
        db_of(ctx)?,
        &ScheduledEventInput {
            record_kind: Some("order".into()),
            record_id: Some(order_id.to_owned()),
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(RELEASE_TOOL.into()),
            ..ScheduledEventInput::new(release_key(order_id), RELEASE_EVENT, at)
        },
    )
    .await
}
