// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Param, Row};
use madops_base::json::iso_ms;
use madops_base::record::row_version;
use serde_json::{Map, Value};

pub fn iso(ms: i64) -> String {
    iso_ms(ms)
}

pub fn iso_value(ms: Option<i64>) -> Value {
    ms.map_or(Value::Null, |at| Value::String(iso_ms(at)))
}

pub fn at(ms: i64) -> Param {
    Param::Text(iso_ms(ms))
}

pub fn at_opt(ms: Option<i64>) -> Param {
    ms.map_or(Param::Null, at)
}

pub fn ms_of(row: &Row, column: &str) -> i64 {
    row.ms(column).unwrap_or(0)
}

pub fn big(row: &Row, column: &str) -> i64 {
    row_version(row, column)
}

pub fn spread(defaults: &Value, data: &Value) -> Value {
    let mut out = match defaults {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    if let Value::Object(map) = data {
        for (key, value) in map {
            out.insert(key.clone(), value.clone());
        }
    }
    Value::Object(out)
}

pub fn with(base: &Value, pairs: Vec<(&str, Value)>) -> Value {
    let mut out = match base {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    for (key, value) in pairs {
        out.insert(key.to_owned(), value);
    }
    Value::Object(out)
}

pub fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

pub fn string_of(value: &Value, key: &str) -> String {
    str_of(value, key).unwrap_or("").to_owned()
}

pub fn bool_of(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub fn strings_of(value: &Value, key: &str) -> Vec<String> {
    value.get(key).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

pub fn unique<T: Clone + PartialEq>(values: &[T]) -> Vec<T> {
    let mut out: Vec<T> = Vec::with_capacity(values.len());
    for value in values {
        if !out.contains(value) {
            out.push(value.clone());
        }
    }
    out
}

pub fn texts(values: &[String]) -> Param {
    Param::array(values)
}

pub fn event(ctx: &madops_base::context::Ctx, kind: &str, record: Option<(&str, &str)>, data: Value) {
    let mut input = madops_base::context::BusinessEventInput::new(kind, madops_base::record::json_object(&data));
    if let Some((record_kind, record_id)) = record {
        input.record_kind = Some(record_kind.to_owned());
        input.record_id = Some(record_id.to_owned());
    }
    ctx.activity.event(input);
}

pub fn tool_error(error: madops_base::error::ToolError) -> madops_base::error::Error {
    madops_base::error::Error::Tool(error)
}

pub fn parsed(schema: &madops_base::z::Schema, value: &Value) -> Result<Value, madops_base::error::Error> {
    schema.parse(value).map_err(|issues| madops_base::error::Error::other(issues.first().map_or_else(|| "invalid stored value".to_owned(), |i| i.message.clone())))
}

pub fn js_replace_all(text: &str, pattern: &regex::Regex, replacement: &str) -> String {
    let mut out = String::new();
    let mut last = 0;
    for found in pattern.find_iter(text) {
        out.push_str(&text[last..found.start()]);
        let mut chars = replacement.char_indices().peekable();
        while let Some((_, c)) = chars.next() {
            if c != '$' {
                out.push(c);
                continue;
            }
            match chars.peek().map(|(_, n)| *n) {
                Some('$') => {
                    out.push('$');
                    chars.next();
                }
                Some('&') => {
                    out.push_str(found.as_str());
                    chars.next();
                }
                Some('`') => {
                    out.push_str(&text[..found.start()]);
                    chars.next();
                }
                Some('\'') => {
                    out.push_str(&text[found.end()..]);
                    chars.next();
                }
                _ => out.push('$'),
            }
        }
        last = found.end();
    }
    out.push_str(&text[last..]);
    out
}

pub fn sha256_hex(text: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}
