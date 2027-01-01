// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cmp::Ordering;

use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use serde_json::{Map, Number, Value};

pub type JsonObject = Map<String, Value>;

pub fn num(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        return Value::Number(Number::from(value as i64));
    }
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}

pub fn iso_ms(ms: i64) -> String {
    match Utc.timestamp_millis_opt(ms) {
        chrono::LocalResult::Single(at) => iso(at),
        _ => String::new(),
    }
}

pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn parse_instant_ms(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text).ok().map(|at| at.timestamp_millis())
}

fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>().ok().filter(|n| *n != u32::MAX)
}

pub fn js_cmp(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

pub fn js_ordered(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(js_ordered).collect()),
        Value::Object(map) => {
            let mut indexed: Vec<(u32, String, Value)> = Vec::new();
            let mut named: Vec<(String, Value)> = Vec::new();
            for (key, item) in map {
                match array_index(&key) {
                    Some(n) => indexed.push((n, key, js_ordered(item))),
                    None => named.push((key, js_ordered(item))),
                }
            }
            if indexed.is_empty() {
                return Value::Object(named.into_iter().collect());
            }
            indexed.sort_by_key(|(n, _, _)| *n);
            let mut out = Map::new();
            for (_, key, item) in indexed {
                out.insert(key, item);
            }
            for (key, item) in named {
                out.insert(key, item);
            }
            Value::Object(out)
        }
        other => other,
    }
}

pub fn normalize_numbers(value: Value) -> Value {
    match value {
        Value::Number(n) if n.as_i64().is_none_or(|i| i.unsigned_abs() > 9_007_199_254_740_991) && n.as_u64().is_none_or(|u| u > 9_007_199_254_740_991) => n.as_f64().map_or(Value::Null, num),
        Value::Array(items) => Value::Array(items.into_iter().map(normalize_numbers).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, normalize_numbers(v))).collect()),
        other => other,
    }
}

pub fn js_number(value: f64) -> String {
    if !value.is_finite() {
        return "null".to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    let sci = format!("{value:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = i32::try_from(digits.len()).unwrap_or(1);
    let n = exp + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat(usize::try_from(n - k).unwrap_or(0)))
    } else if 0 < n && n <= 21 {
        let (a, b) = digits.split_at(usize::try_from(n).unwrap_or(0));
        format!("{a}.{b}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat(usize::try_from(-n).unwrap_or(0)))
    } else {
        let sign = if n - 1 < 0 { '-' } else { '+' };
        let (first, rest) = digits.split_at(1);
        if rest.is_empty() { format!("{first}e{sign}{}", (n - 1).abs()) } else { format!("{first}.{rest}e{sign}{}", (n - 1).abs()) }
    };
    if negative { format!("-{body}") } else { body }
}

fn write_string(out: &mut String, text: &str) {
    if text.bytes().any(|c| c < 0x20 || c == b'"' || c == b'\\') {
        out.push_str(&serde_json::to_string(text).unwrap_or_default());
    } else {
        out.push('"');
        out.push_str(text);
        out.push('"');
    }
}

fn write_json(out: &mut String, value: &Value, indent: Option<usize>) {
    let line = |out: &mut String, extra: usize| {
        if let Some(n) = indent {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', n + extra));
        }
    };
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            const SAFE: u64 = 9_007_199_254_740_991;
            if let Some(i) = n.as_i64().filter(|i| i.unsigned_abs() <= SAFE) {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64().filter(|u| *u <= SAFE) {
                out.push_str(&u.to_string());
            } else {
                out.push_str(&js_number(n.as_f64().unwrap_or(0.0)));
            }
        }
        Value::String(s) => write_string(out, s),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                line(out, 2);
                write_json(out, item, indent.map(|n| n + 2));
            }
            if !items.is_empty() {
                line(out, 0);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let field = |(i, (key, item)): (usize, (&String, &Value))| {
                if i > 0 {
                    out.push(',');
                }
                line(out, 2);
                write_string(out, key);
                out.push_str(if indent.is_some() { ": " } else { ":" });
                write_json(out, item, indent.map(|n| n + 2));
            };
            if map.keys().any(|key| array_index(key).is_some()) {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_by_key(|(key, _)| array_index(key).unwrap_or(u32::MAX));
                entries.into_iter().enumerate().for_each(field);
            } else {
                map.iter().enumerate().for_each(field);
            }
            if !map.is_empty() {
                line(out, 0);
            }
            out.push('}');
        }
    }
}

pub fn stringify(value: &Value) -> String {
    let mut out = String::new();
    write_json(&mut out, value, None);
    out
}

pub fn stringify_pretty(value: &Value) -> String {
    let mut out = String::new();
    write_json(&mut out, value, Some(0));
    out
}

pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_json(&mut out, &sort_keys(value), None);
    out
}

fn sort_keys(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sort_keys).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| js_cmp(a, b));
            let mut out = Map::new();
            for key in keys {
                if let Some(item) = map.get(key) {
                    out.insert(key.clone(), sort_keys(item));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

pub fn same_value(a: &Value, b: &Value) -> bool {
    canonical_json(a) == canonical_json(b)
}

pub fn without_nulls(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(without_nulls).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(_, item)| !item.is_null())
                .map(|(key, item)| (key.clone(), without_nulls(item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

pub fn obj(value: &Value) -> Option<&JsonObject> {
    value.as_object()
}

pub fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

pub fn has(value: &Value, key: &str) -> bool {
    value.as_object().is_some_and(|map| map.contains_key(key))
}

pub fn text_of<'a>(value: &'a Value, key: &str) -> &'a str {
    str_of(value, key).unwrap_or_default()
}

pub fn string_of(value: &Value, key: &str) -> Option<String> {
    str_of(value, key).map(str::to_owned)
}

pub fn str_in<'a>(map: &'a JsonObject, key: &str) -> Option<&'a str> {
    map.get(key).and_then(Value::as_str)
}

pub fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

pub fn strings_of(value: &Value, key: &str) -> Vec<String> {
    strings(value.get(key))
}

pub fn list_of(value: &Value, key: &str) -> Vec<Value> {
    value.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

pub fn object_of(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    }
}
