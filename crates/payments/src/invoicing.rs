// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::ToolError;
use madops_base::json::JsonObject;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::common::{NUMBER_PREFIX, invalid};
use madops_base::shared::words::{counted, words};
use crate::invoice_terms::{FeePolicy, late_fee_input, late_fee_out, late_fee_stored, policy_of, tips_input, tips_out, tips_stored};
use crate::schemas::{late_fee, settings_schema, tips};
use crate::util::{get, num, opt_i64, s};

pub const DUE_DAYS: i64 = 14;
pub const EXPIRY_DAYS: i64 = 30;

fn text(max: f64) -> Schema {
    z::string().trim().max(max).nullable().optional()
}

const MESSAGES: [(&str, &str); 5] = [
    ("receipt", "server.receipt.received"),
    ("failed", "server.subscription.failed"),
    ("cancelled", "server.subscription.ended"),
    ("ending", "server.subscription.ending"),
    ("over", "server.subscription.over"),
];

fn prefix() -> Schema {
    z::string().regex(NUMBER_PREFIX, Some("A prefix is 1 to 20 letters, digits, spaces or . _ / # -, and does not end in a digit.")).nullable().optional()
}

pub fn invoicing_input() -> Schema {
    z::object([
        (
            "business",
            z::object([("name", text(200.0)), ("logoUrl", z::url().max(2000.0).nullable().optional()), ("address", text(1000.0)), ("phone", text(50.0)), ("website", text(500.0)), ("taxNumber", text(60.0).describe("The business's VAT number, NIF, EIN or ABN, printed on its invoices and receipts as typed."))]).optional(),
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
        (
            "messages",
            z::object(MESSAGES.map(|(key, _)| (key, z::object([("on", z::boolean()), ("text", text(2000.0)), ("ours", z::string().optional().describe("Not saved: taken so that what was read can be sent back."))]).optional())))
                .optional()
                .describe("Messages to customers: a receipt for a payment, order or refund (receipt), a subscription's payment that failed (failed), its end after the last failed try (cancelled), its cancellation confirmed (ending) and its end because what it gave access to is over (over). on: false stops one. text replaces our sentence (a refund, a free trial, an order paid by gift card alone and an end that leaves access keep ours) and may hold {{product}}, {{amount}} and {{date}}; one that a message has no value for is left out. Sent without text, a message goes back to our sentence, also with on: false."),
        ),
    ])
}

pub fn invoicing_schema() -> Schema {
    let ns = || z::string().nullable();
    z::object([
        ("business", z::object([("name", ns()), ("logoUrl", ns()), ("address", ns()), ("phone", ns()), ("website", ns()), ("taxNumber", ns())])),
        ("sender", z::object([("fromName", ns()), ("fromEmail", ns()), ("fromNumber", ns())])),
        ("invoices", z::object([("title", ns()), ("terms", ns()), ("prefix", z::string()), ("dueDays", z::number().int())])),
        ("estimates", z::object([("title", ns()), ("terms", ns()), ("prefix", z::string()), ("expiryDays", z::number().int())])),
        ("partialPayments", z::object([("allowed", z::boolean()), ("minimumBps", z::number().int().nullable())])),
        ("lateFee", late_fee().nullable()),
        ("tips", tips().nullable()),
        ("receipts", z::object([("title", ns()), ("prefix", ns()), ("startNumber", z::number().int().nullable()), ("subject", ns())])),
        ("messages", z::object(MESSAGES.map(|(key, _)| (key, z::object([("on", z::boolean()), ("text", ns()), ("ours", z::string().describe("Our own sentence, which goes out while text is null."))]))))),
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

pub fn expiry_days_of(settings: &Value) -> i64 {
    let v = part(settings, "estimates", "expiryDays");
    if v.is_null() { EXPIRY_DAYS } else { num(v) }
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

pub fn invoice_title(settings: &Value) -> Option<String> {
    filled(part(settings, "invoices", "title"))
}

pub fn business_details(settings: &Value) -> Value {
    let f = |key: &str| filled(part(settings, "business", key));
    json!({ "address": f("address"), "phone": f("phone"), "website": f("website"), "taxNumber": f("taxNumber") })
}

pub fn business_details_schema() -> Schema {
    let ns = || z::string().nullable();
    z::object([("address", ns()), ("phone", ns()), ("website", ns()), ("taxNumber", ns())])
}

pub fn sender_of(settings: &Value) -> (Option<String>, Option<String>, Option<String>) {
    let f = |key: &str| filled(part(settings, "sender", key));
    (f("fromName"), f("fromEmail"), f("fromNumber"))
}

fn message_on(settings: &Value, message: &str) -> bool {
    get(part(settings, "messages", message), "on") != &Value::Bool(false)
}

pub fn sends_receipts(settings: &Value) -> bool {
    message_on(settings, "receipt")
}

pub fn message_text(settings: &Value, message: &str, values: &[(&str, &str)]) -> Option<Option<String>> {
    message_on(settings, message).then(|| filled(get(part(settings, "messages", message), "text")).map(|text| with_values(&text, values)).filter(|text| !text.trim().is_empty()))
}

fn with_values(text: &str, values: &[(&str, &str)]) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some((before, (name, after))) = rest.split_once("{{").and_then(|(before, on)| Some((before, on.split_once("}}")?))) {
        out.push_str(before);
        rest = after;
        match values.iter().find(|(key, value)| *key == name.trim() && !value.is_empty()) {
            Some((_, value)) => out.push_str(value),
            None => {
                out.truncate(out.trim_end_matches(' ').len());
                if out.is_empty() || out.ends_with('\n') {
                    rest = rest.trim_start_matches(' ');
                }
            }
        }
    }
    out + rest
}

pub struct ReceiptSettings {
    pub title: Option<String>,
    pub subject: Option<String>,
    pub numbered: Option<(String, i64)>,
}

pub fn receipt_settings(settings: &Value) -> ReceiptSettings {
    let f = |key: &str| filled(part(settings, "receipts", key));
    let start = part(settings, "receipts", "startNumber");
    let prefix = f("prefix");
    let numbered = (prefix.is_some() || !start.is_null()).then(|| (prefix.unwrap_or_else(|| "RCP-".into()), if start.is_null() { 1 } else { num(start) }));
    ReceiptSettings { title: f("title"), subject: f("subject"), numbered }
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

fn messages_out(settings: &Value, language: &str) -> Value {
    let tries = crate::util::arr(settings, "retry_days").len() as u64 + 1;
    let values = [("what", "{{product}}"), ("name", "{{product}}"), ("amount", "{{amount}}"), ("day", "{{date}}")];
    let ours = |key: &str| if key == "server.subscription.ended" { counted(language, key, tries, &values) } else { words(language, key, &values) };
    MESSAGES.iter().map(|(key, said)| ((*key).to_owned(), json!({ "on": message_on(settings, key), "text": filled(get(part(settings, "messages", key), "text")), "ours": ours(said) }))).collect::<Map<_, _>>().into()
}

pub fn invoicing_out(settings: &Value, language: &str) -> Value {
    let f = |section: &str, key: &str| filled(part(settings, section, key));
    let tips = get(kept(settings), "tips");
    let start = part(settings, "receipts", "startNumber");
    json!({
        "business": { "name": f("business", "name"), "logoUrl": f("business", "logoUrl"), "address": f("business", "address"), "phone": f("business", "phone"), "website": f("business", "website"), "taxNumber": f("business", "taxNumber") },
        "sender": { "fromName": f("sender", "fromName"), "fromEmail": f("sender", "fromEmail"), "fromNumber": f("sender", "fromNumber") },
        "invoices": { "title": f("invoices", "title"), "terms": f("invoices", "terms"), "prefix": invoice_prefix(settings), "dueDays": due_days_of(settings) },
        "estimates": { "title": f("estimates", "title"), "terms": f("estimates", "terms"), "prefix": estimate_prefix(settings), "expiryDays": expiry_days_of(settings) },
        "partialPayments": { "allowed": partial_allowed(settings), "minimumBps": partial_minimum_bps(settings) },
        "lateFee": default_fee_out(settings),
        "tips": if tips.is_null() { Value::Null } else { tips_out(Some(tips), &s(tips, "currency").unwrap_or_default()) },
        "receipts": { "title": f("receipts", "title"), "prefix": f("receipts", "prefix"), "startNumber": if start.is_null() { Value::Null } else { start.clone() }, "subject": f("receipts", "subject") },
        "messages": messages_out(settings, language),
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
        for section in ["business", "sender", "invoices", "estimates", "partialPayments", "receipts", "messages"] {
            let mut merged = over(current.get(section), given.get(section));
            if let Some(Value::Object(messages)) = merged.as_mut().filter(|_| section == "messages") {
                messages.values_mut().filter_map(Value::as_object_mut).for_each(|message| drop(message.shift_remove("ours")));
            }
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
