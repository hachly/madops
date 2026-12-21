// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::{iso_ms, js_number, parse_instant_ms};
use serde_json::{Map, Value};

pub type Row = Map<String, Value>;

pub async fn rows_of(db: &Db, sql: &str, params: &[Param]) -> Result<Vec<Row>, Error> {
    Ok(db
        .query(sql, params)
        .await?
        .into_iter()
        .map(|r| match r.to_json() {
            Value::Object(map) => map,
            _ => Map::new(),
        })
        .collect())
}

pub async fn one_of(db: &Db, sql: &str, params: &[Param]) -> Result<Option<Row>, Error> {
    Ok(rows_of(db, sql, params).await?.into_iter().next())
}

pub fn str_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.as_f64().map(js_number).unwrap_or_else(|| n.to_string()),
        other => madops_base::json::stringify(other),
    }
}

pub fn get<'a>(row: &'a Row, column: &str) -> &'a Value {
    row.get(column).unwrap_or(&Value::Null)
}

pub fn s(row: &Row, column: &str) -> String {
    str_of(get(row, column))
}

pub fn text(row: &Row, column: &str) -> Option<String> {
    match get(row, column) {
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

pub fn id_of(row: &Row) -> String {
    s(row, "id")
}

pub fn ms_of(value: &Value) -> Option<i64> {
    match value {
        Value::String(text) => parse_instant_ms(text).or_else(|| madops_base::js::date_parse(text)),
        Value::Number(n) => n.as_f64().map(|f| f as i64),
        _ => None,
    }
}

pub fn ms(row: &Row, column: &str) -> Option<i64> {
    ms_of(get(row, column))
}

pub fn iso_at(row: &Row, column: &str) -> Option<String> {
    ms(row, column).map(iso_ms)
}

pub fn num(row: &Row, column: &str) -> f64 {
    num_of(get(row, column))
}

pub fn num_of(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => madops_base::shared::js::number(s),
        Value::Bool(true) => 1.0,
        Value::Null | Value::Bool(false) => 0.0,
        _ => f64::NAN,
    }
}

pub fn int(row: &Row, column: &str) -> i64 {
    let n = num(row, column);
    if n.is_finite() { n as i64 } else { 0 }
}

pub fn version(row: &Row) -> i64 {
    int(row, "version")
}

pub fn truthy(row: &Row, column: &str) -> bool {
    madops_base::js::truthy(get(row, column))
}

pub fn strings(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items.iter().map(str_of).collect(),
        _ => Vec::new(),
    }
}

pub fn list(row: &Row, column: &str) -> Vec<String> {
    strings(get(row, column))
}

pub fn p(value: impl Into<Param>) -> Param {
    value.into()
}

pub fn pv(value: &Value) -> Param {
    Param::from_value(value)
}

pub fn arr<T: AsRef<str>>(items: &[T]) -> Param {
    Param::array(items)
}

pub fn jp(value: &Value) -> Param {
    if value.is_null() {
        Param::Null
    } else {
        Param::Text(madops_base::json::stringify(value))
    }
}

pub fn js(value: &Value) -> Param {
    Param::Text(madops_base::json::stringify(value))
}

pub fn iso_value(value: &Value) -> Value {
    madops_base::record::iso(value).map_or(Value::Null, Value::String)
}

pub fn opt_str(value: &Value) -> Value {
    match value {
        Value::String(_) => value.clone(),
        _ => Value::Null,
    }
}

pub fn place_params(place: &madops_base::record::Place) -> Vec<Param> {
    vec![
        Param::from(place.sub_account_id.as_str()),
        Param::from(place.account_id.as_str()),
    ]
}

pub fn obj(value: &Value) -> Row {
    match value {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    }
}

pub fn nullable(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

pub fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

pub fn placeholder(params: &mut Vec<Param>, value: Param) -> String {
    params.push(value);
    format!("${}", params.len())
}

pub fn parse_int(text: &str) -> Option<i64> {
    let rest = madops_base::shared::js::trim(text);
    let (negative, digits) = match rest.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, rest.strip_prefix('+').unwrap_or(rest)),
    };
    let leading: String = digits.chars().take_while(char::is_ascii_digit).collect();
    if leading.is_empty() {
        return None;
    }
    let value: i64 = leading.parse().ok()?;
    Some(if negative { -value } else { value })
}
