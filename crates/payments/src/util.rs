// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Param, Row};
use madops_base::json::JsonObject;
use serde_json::{Map, Value};

pub fn num(value: &Value) -> i64 {
    match value {
        Value::Null => 0,
        Value::Bool(b) => i64::from(*b),
        Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().map_or(0, |f| f as i64)),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                0
            } else {
                t.parse::<i64>().ok().or_else(|| t.parse::<f64>().ok().map(|f| f as i64)).unwrap_or(0)
            }
        }
        _ => 0,
    }
}

pub fn numf(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() { 0.0 } else { t.parse::<f64>().unwrap_or(f64::NAN) }
        }
        _ => f64::NAN,
    }
}

pub fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

pub fn n(value: &Value, key: &str) -> i64 {
    num(get(value, key))
}

pub fn s(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub fn st(value: &Value, key: &str) -> String {
    s(value, key).unwrap_or_default()
}

pub fn filled(value: &Value, key: &str) -> Option<String> {
    s(value, key).filter(|v| !v.is_empty())
}

pub fn b(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool) == Some(true)
}

pub fn is_null(value: &Value, key: &str) -> bool {
    value.get(key).is_none_or(Value::is_null)
}

pub fn opt_i64(value: &Value, key: &str) -> Option<i64> {
    match value.get(key) {
        None | Some(Value::Null) => None,
        Some(v) => Some(num(v)),
    }
}

pub fn arr<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

pub fn strings(value: &Value, key: &str) -> Vec<String> {
    arr(value, key).iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

pub fn is_object(value: &Value) -> bool {
    value.is_object()
}

pub fn object(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

pub fn rows_json(rows: &[Row]) -> Vec<Value> {
    rows.iter().map(Row::to_json).collect()
}

pub fn row_json(row: Option<Row>) -> Option<Value> {
    row.map(|r| r.to_json())
}

pub fn opt<T: Into<Param>>(value: Option<T>) -> Param {
    match value {
        Some(v) => v.into(),
        None => Param::Null,
    }
}

pub fn text_of(value: &Value) -> Param {
    Param::from_value(value)
}

pub fn ids(values: &[String]) -> Param {
    Param::array(values)
}

pub fn iso(value: &Value) -> Value {
    match value {
        Value::Null => Value::Null,
        Value::String(t) => madops_base::json::parse_instant_ms(t).map_or_else(|| madops_base::js::date_parse(t).map_or(Value::Null, |ms| Value::String(madops_base::json::iso_ms(ms))), |ms| Value::String(madops_base::json::iso_ms(ms))),
        Value::Number(n) => n.as_i64().map_or(Value::Null, |ms| Value::String(madops_base::json::iso_ms(ms))),
        _ => Value::Null,
    }
}

pub fn iso_or_empty(value: &Value) -> Value {
    match iso(value) {
        Value::Null => Value::String(String::new()),
        v => v,
    }
}

pub fn day(value: &Value) -> String {
    match value {
        Value::String(t) => t.chars().take(10).collect(),
        Value::Number(n) => madops_base::json::iso_ms(n.as_i64().unwrap_or(0)).chars().take(10).collect(),
        _ => String::new(),
    }
}

pub fn day_of_ms(ms: i64) -> String {
    madops_base::json::iso_ms(ms).chars().take(10).collect()
}

pub fn unique(values: impl IntoIterator<Item = String>) -> Vec<String> {
    values.into_iter().collect::<madops_base::indexmap::IndexSet<_>>().into_iter().collect()
}

pub fn plural(n: i64, one: &str, many: &str) -> String {
    if n == 1 { one.to_owned() } else { many.to_owned() }
}

pub fn ms_of(value: &Value) -> Option<i64> {
    match value {
        Value::String(t) => madops_base::json::parse_instant_ms(t).or_else(|| madops_base::js::date_parse(t)),
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

pub fn js_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => madops_base::json::js_number(n.as_f64().unwrap_or(0.0)),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_owned(),
        Value::Array(items) => js_join(items, ","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

pub fn js_join(items: &[Value], separator: &str) -> String {
    items.iter().map(|v| if v.is_null() { String::new() } else { js_string(v) }).collect::<Vec<_>>().join(separator)
}

pub fn js_values(value: &Value) -> Vec<Value> {
    match value {
        Value::Object(map) => madops_base::js::js_keys(map).into_iter().map(|k| map[k].clone()).collect(),
        _ => Vec::new(),
    }
}
