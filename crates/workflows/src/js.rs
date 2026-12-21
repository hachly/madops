// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::json::stringify;
use madops_base::z::{number_string, string_to_number, value_string};
use serde_json::{Map, Value};

pub type Obj = Map<String, Value>;

pub fn text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => number_string(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => stringify(other),
    }
}

pub fn string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(v) => value_string(v),
    }
}

pub fn number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => string_to_number(s),
        Some(v @ Value::Array(_)) => string_to_number(&value_string(v)),
        Some(Value::Object(_)) => f64::NAN,
    }
}

pub fn is_object(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Object(_)))
}

pub fn obj(value: Option<&Value>) -> Option<&Obj> {
    value.and_then(Value::as_object)
}

pub fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

pub fn nonempty_str(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

pub fn or_null(value: Option<&Value>) -> Value {
    match value {
        None | Some(Value::Null) => Value::Null,
        Some(v) => v.clone(),
    }
}

pub fn type_of(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => "object",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
    }
}

pub fn num_value(x: f64) -> Value {
    madops_base::z::number_value(x)
}

pub fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map_or_else(Vec::new, |items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

pub fn js_lower_trim(text: &str) -> String {
    madops_base::z::js_trim(text).to_lowercase()
}

#[derive(Clone, Debug, PartialEq)]
pub struct WallParts {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub weekday: u32,
}

pub fn wall_parts(at: i64, zone: &str) -> WallParts {
    use chrono::{Datelike, Timelike};
    let wall = at + madops_base::shared::wall_clock::offset_at(at, zone);
    let time = chrono::DateTime::from_timestamp_millis(wall).unwrap_or_default().naive_utc();
    WallParts { year: i64::from(time.year()), month: time.month(), day: time.day(), hour: time.hour(), minute: time.minute(), weekday: time.weekday().num_days_from_sunday() }
}
