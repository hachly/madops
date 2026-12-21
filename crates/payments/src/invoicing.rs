// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::ToolError;
use madops_base::json::JsonObject;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::common::{NUMBER_PREFIX, invalid};
use crate::invoice_terms::{FeePolicy, late_fee_input, late_fee_out, late_fee_stored, policy_of, tips_input, tips_out, tips_stored};
use crate::schemas::{late_fee, settings_schema, tips};
use crate::util::{get, num, opt_i64, s};

pub const DUE_DAYS: i64 = 14;

fn text(max: f64) -> Schema {
    z::string().trim().max(max).nullable().optional()
}

fn prefix() -> Schema {
    z::string().regex(NUMBER_PREFIX, Some("A prefix is 1 to 20 letters, digits, spaces or . _ / # -, and does not end in a digit.")).nullable().optional()
}

pub fn invoicing_input() -> Schema {
    z::object([
        (
            "business",
            z::object([("name", text(200.0)), ("logoUrl", z::url().max(2000.0).nullable().optional()), ("address", text(1000.0)), ("phone", text(50.0)), ("website", text(500.0))]).optional(),
        ),
        ("sender", z::object([("fromName", text(200.0)), ("fromEmail", z::email().max(320.0).nullable().optional()), ("fromNumber", text(50.0))]).optional()),
        (
            "invoices",
            z::object([("title", text(100.0)), ("terms", text(20_000.0)), ("prefix", prefix()), ("dueDays", z::whole_number_in(Some(0.0), Some(3650.0)).nullable().optional())]).optional(),
        ),
        (
            "estimates",
            z::object([("title", text(100.0)), ("terms", text(20_000.0)), ("prefix", prefix()), ("expiryDays", z::whole_number_in(Some(1.0), Some(3650.0)).nullable().optional())])
                .optional(),
        ),
        ("partialPayments", z::object([("allowed", z::boolean().optional()), ("minimumBps", z::whole_number_in(Some(1.0), Some(10_000.0)).nullable().optional())]).optional()),
        ("tips", tips_input().nullable().optional()),
        (
            "lateFee",
            z::preprocess(
                |v, _| match v {
                    Some(Value::Object(map)) => Some(Value::Object(map.into_iter().filter(|(k, x)| !((k == "amount" || k == "bps") && x.is_null())).collect())),
                    other => other,
                },
                late_fee_input(),
            )
            .nullable()
            .optional(),
        ),
        (
            "receipts",
            z::object([("title", text(100.0)), ("prefix", prefix()), ("startNumber", z::whole_number_in(Some(1.0), None).nullable().optional()), ("subject", text(300.0))]).optional(),
        ),
    ])
}

pub fn invoicing_schema() -> Schema {
    let ns = || z::string().nullable();
    z::object([
        ("business", z::object([("name", ns()), ("logoUrl", ns()), ("address", ns()), ("phone", ns()), ("website", ns())])),
        ("sender", z::object([("fromName", ns()), ("fromEmail", ns()), ("fromNumber", ns())])),
        ("invoices", z::object([("title", ns()), ("terms", ns()), ("prefix", z::string()), ("dueDays", z::number().int())])),
        ("estimates", z::object([("title", ns()), ("terms", ns()), ("prefix", z::string()), ("expiryDays", z::number().int().nullable())])),
        ("partialPayments", z::object([("allowed", z::boolean()), ("minimumBps", z::number().int().nullable())])),
        ("lateFee", late_fee().nullable()),
        ("tips", tips().nullable()),
        ("receipts", z::object([("title", ns()), ("prefix", ns()), ("startNumber", z::number().int().nullable()), ("subject", ns())])),
    ])
}

pub fn settings_out_schema() -> Schema {
    settings_schema().extend([("invoicing", invoicing_schema())])
}

fn kept(settings: &Value) -> &Value {
    match settings.get("invoicing") {
        Some(v @ Value::Object(_)) => v,
        _ => &Value::Null,
    }
}

fn part<'a>(settings: &'a Value, section: &str, key: &str) -> &'a Value {
    get(get(kept(settings), section), key)
}

fn filled(value: &Value) -> Option<String> {
    value.as_str().filter(|v| !v.is_empty()).map(str::to_owned)
}

pub fn invoice_prefix(settings: &Value) -> String {
    filled(part(settings, "invoices", "prefix")).unwrap_or_else(|| "INV-".into())
}

pub fn estimate_prefix(settings: &Value) -> String {
    filled(part(settings, "estimates", "prefix")).unwrap_or_else(|| "EST-".into())
}

pub fn due_days_of(settings: &Value) -> i64 {
    let v = part(settings, "invoices", "dueDays");
    if v.is_null() { DUE_DAYS } else { num(v) }
}

pub fn expiry_days_of(settings: &Value) -> Option<i64> {
    let v = part(settings, "estimates", "expiryDays");
    if v.is_null() { None } else { Some(num(v)) }
}

pub fn invoice_terms(settings: &Value) -> Option<String> {
    filled(part(settings, "invoices", "terms"))
}

pub fn estimate_title(settings: &Value) -> Option<String> {
    filled(part(settings, "estimates", "title"))
}

pub fn estimate_terms(settings: &Value) -> Option<String> {
    filled(part(settings, "estimates", "terms"))
}

pub fn partial_allowed(settings: &Value) -> bool {
    part(settings, "partialPayments", "allowed").as_bool().unwrap_or(false)
}

pub fn partial_minimum_bps(settings: &Value) -> Option<i64> {
    let v = part(settings, "partialPayments", "minimumBps");
    if v.is_null() { None } else { Some(num(v)) }
}

pub fn default_tips(settings: &Value, currency: &str) -> Option<Value> {
    let tips = get(kept(settings), "tips");
    if tips.is_null() || (s(tips, "kind").as_deref() == Some("amount") && s(tips, "currency").as_deref() != Some(currency)) {
        return None;
    }
    Some(json!({ "kind": get(tips, "kind").clone(), "values": get(tips, "values").clone() }))
}

pub fn default_fee_policy(settings: &Value, currency: &str) -> Option<FeePolicy> {
    let full = get(kept(settings), "lateFee");
    if !full.is_null() {
        let amounts = s(full, "kind").as_deref() == Some("amount") || opt_i64(full, "maxMicros").is_some();
        return if amounts && s(full, "currency").as_deref() != Some(currency) { None } else { policy_of(full) };
    }
    let micros = get(settings, "late_fee_micros");
    let after = get(settings, "late_fee_after_days");
    let fee_currency = s(settings, "late_fee_currency").unwrap_or_else(|| currency.to_owned());
    if micros.is_null() || num(micros) <= 0 || after.is_null() || fee_currency != currency {
        return None;
    }
    Some(FeePolicy { flat_micros: Some(num(micros)), bps: None, first_day: num(after), every: None, max_micros: None })
}

fn default_fee_out(settings: &Value) -> Value {
    let full = get(kept(settings), "lateFee");
    if !full.is_null() {
        return late_fee_out(Some(full), &s(full, "currency").unwrap_or_default());
    }
    let micros = get(settings, "late_fee_micros");
    let after = get(settings, "late_fee_after_days");
    if micros.is_null() || after.is_null() {
        return Value::Null;
    }
    let currency = s(settings, "late_fee_currency").unwrap_or_else(|| "USD".into());
    json!({
        "kind": "amount",
        "amount": { "amountMicros": num(micros), "currency": currency },
        "bps": null,
        "graceDays": (num(after) - 1).max(0),
        "every": null,
        "max": null,
    })
}

pub fn invoicing_out(settings: &Value) -> Value {
    let f = |section: &str, key: &str| filled(part(settings, section, key));
    let tips = get(kept(settings), "tips");
    let start = part(settings, "receipts", "startNumber");
    json!({
        "business": { "name": f("business", "name"), "logoUrl": f("business", "logoUrl"), "address": f("business", "address"), "phone": f("business", "phone"), "website": f("business", "website") },
        "sender": { "fromName": f("sender", "fromName"), "fromEmail": f("sender", "fromEmail"), "fromNumber": f("sender", "fromNumber") },
        "invoices": { "title": f("invoices", "title"), "terms": f("invoices", "terms"), "prefix": invoice_prefix(settings), "dueDays": due_days_of(settings) },
        "estimates": { "title": f("estimates", "title"), "terms": f("estimates", "terms"), "prefix": estimate_prefix(settings), "expiryDays": expiry_days_of(settings) },
        "partialPayments": { "allowed": partial_allowed(settings), "minimumBps": partial_minimum_bps(settings) },
        "lateFee": default_fee_out(settings),
        "tips": if tips.is_null() { Value::Null } else { tips_out(Some(tips), &s(tips, "currency").unwrap_or_default()) },
        "receipts": { "title": f("receipts", "title"), "prefix": f("receipts", "prefix"), "startNumber": if start.is_null() { Value::Null } else { start.clone() }, "subject": f("receipts", "subject") },
    })
}

fn over(current: Option<&Value>, given: Option<&Value>) -> Option<Value> {
    let Some(given) = given else { return current.cloned() };
    let mut next: JsonObject = match current {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    if let Value::Object(given) = given {
        for (key, value) in given {
            if value.is_null() || value.as_str() == Some("") {
                next.shift_remove(key);
            } else {
                next.insert(key.clone(), value.clone());
            }
        }
    }
    Some(Value::Object(next))
}

pub fn invoicing_with(current: &Value, given: Option<&Value>, late_fee: Option<&Value>, currency: &str) -> Result<Value, ToolError> {
    let mut next: JsonObject = match current {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    fn set(next: &mut JsonObject, key: &str, value: Option<Value>) {
        match value {
            None => {
                next.shift_remove(key);
            }
            Some(Value::Object(map)) if map.is_empty() => {
                next.shift_remove(key);
            }
            Some(v) => {
                next.insert(key.to_owned(), v);
            }
        }
    }
    if let Some(given) = given {
        for section in ["business", "sender", "invoices", "estimates", "partialPayments", "receipts"] {
            let merged = over(current.get(section), given.get(section));
            set(&mut next, section, merged);
        }
        if let Some(tips_given) = given.get("tips") {
            let named = crate::util::arr(tips_given, "amounts").iter().find_map(|a| s(a, "currency")).unwrap_or_else(|| currency.to_owned());
            let tips = tips_stored(Some(tips_given), &named, "invoicing.tips")?;
            set(
                &mut next,
                "tips",
                tips.map(|t| {
                    let mut t = crate::util::object(t);
                    t.insert("currency".into(), json!(named));
                    Value::Object(t)
                }),
            );
        }
    }
    if let Some(late_fee) = late_fee {
        if late_fee.is_null() || s(late_fee, "kind").as_deref() == Some("none") {
            next.shift_remove("lateFee");
        } else {
            let from_amount = if s(late_fee, "kind").as_deref() == Some("amount") { s(get(late_fee, "amount"), "currency") } else { None };
            let named = from_amount.or_else(|| s(get(late_fee, "max"), "currency")).unwrap_or_else(|| currency.to_owned());
            let Some(stored) = late_fee_stored(Some(late_fee), &named, "lateFee")? else {
                return Err(invalid("lateFee", "Give a late fee, or null for none."));
            };
            let mut stored = crate::util::object(stored);
            stored.insert("currency".into(), json!(named));
            next.insert("lateFee".into(), Value::Object(stored));
        }
    }
    Ok(Value::Object(next))
}
