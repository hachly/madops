// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use chrono::NaiveDate;
use madops_base::error::ToolError;
use madops_base::record::invalid;
use madops_base::shared::js;
use madops_base::shared::wall_clock::{TIME_ZONE_WANTED, is_full_time_zone_name};
use madops_base::shared::{DEFAULT_PHONE_COUNTRY, example_phone, normalise_email, normalise_phone};
use serde_json::{Map, Value, json};

#[derive(Clone, Debug, PartialEq)]
pub struct ContactValue {
    pub value: String,
    pub label: Option<String>,
    pub primary: bool,
}

impl ContactValue {
    pub fn to_json(&self) -> Value {
        json!({ "value": self.value, "label": self.label, "primary": self.primary })
    }

    pub fn from_json(value: &Value) -> Self {
        Self {
            value: value.get("value").and_then(Value::as_str).unwrap_or("").to_owned(),
            label: value.get("label").and_then(Value::as_str).map(str::to_owned),
            primary: value.get("primary").and_then(Value::as_bool).unwrap_or(false),
        }
    }
}

pub fn values_json(list: &[ContactValue]) -> Value {
    Value::Array(list.iter().map(ContactValue::to_json).collect())
}

pub fn values_from(value: &Value) -> Vec<ContactValue> {
    value.as_array().map_or_else(Vec::new, |items| items.iter().map(ContactValue::from_json).collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Email,
    Phone,
}

impl ValueKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Phone => "phone",
        }
    }
}

pub fn normalise(kind: ValueKind, raw: &str, country: Option<&str>) -> Option<String> {
    match kind {
        ValueKind::Email => normalise_email(raw),
        ValueKind::Phone => normalise_phone(raw, Some(country.unwrap_or(DEFAULT_PHONE_COUNTRY))),
    }
}

pub fn checked_value(kind: ValueKind, raw: &str, path: &str, country: Option<&str>) -> Result<String, ToolError> {
    let country = country.unwrap_or(DEFAULT_PHONE_COUNTRY);
    normalise(kind, raw, Some(country)).ok_or_else(|| {
        invalid(
            path,
            match kind {
                ValueKind::Email => format!("\"{raw}\" is not a valid email address."),
                ValueKind::Phone => format!("\"{raw}\" is not a valid phone number; give it with its country code, such as {}.", example_phone(Some(country))),
            },
        )
    })
}

pub fn checked_list(kind: ValueKind, given: &[Value], before: &[ContactValue], path: &str, country: Option<&str>) -> Result<Vec<ContactValue>, ToolError> {
    let mut out: Vec<ContactValue> = Vec::new();
    for (i, item) in given.iter().enumerate() {
        let raw = item.get("value").and_then(Value::as_str).unwrap_or("");
        let value = checked_value(kind, raw, &format!("{path}.{i}.value"), country)?;
        let primary = item.get("primary") == Some(&Value::Bool(true));
        if let Some(twin) = out.iter_mut().find(|v| v.value == value) {
            if primary {
                twin.primary = true;
            }
            continue;
        }
        let label = match item.get("label") {
            None => before.iter().find(|v| v.value == value).and_then(|v| v.label.clone()),
            Some(label) => label.as_str().map(str::to_owned),
        };
        let label = label.and_then(|l| {
            let trimmed = js::trim(&l);
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        out.push(ContactValue { value, label, primary });
    }
    let mut marked = false;
    for v in &mut out {
        if v.primary && marked {
            v.primary = false;
        } else if v.primary {
            marked = true;
        }
    }
    if !out.is_empty() && !marked {
        out[0].primary = true;
    }
    Ok(out)
}

pub fn with_primary(list: &[ContactValue], value: &str) -> Vec<ContactValue> {
    let mut out: Vec<ContactValue> = list.iter().filter(|v| !v.primary && v.value != value).cloned().collect();
    let old = list.iter().position(|v| v.primary);
    let primary = ContactValue { value: value.to_owned(), label: old.and_then(|at| list[at].label.clone()), primary: true };
    let at = old.unwrap_or(0);
    out.insert(at.min(out.len()), primary);
    out
}

pub fn with_added(list: &[ContactValue], value: &str) -> Vec<ContactValue> {
    let mut out = list.to_vec();
    if !list.iter().any(|v| v.value == value) {
        out.push(ContactValue { value: value.to_owned(), label: None, primary: list.is_empty() });
    }
    out
}

pub fn primary_of(list: &[ContactValue]) -> Option<String> {
    list.iter().find(|v| v.primary).map(|v| v.value.clone())
}

pub fn checked_date(raw: &str, path: &str) -> Result<String, ToolError> {
    let value = js::trim(raw);
    let shaped = value.len() == 10
        && value.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
    if !shaped || NaiveDate::parse_from_str(value, "%Y-%m-%d").is_err() {
        return Err(invalid(path, format!("\"{raw}\" is not a date; give it as YYYY-MM-DD, such as 1990-12-10.")));
    }
    Ok(value.to_owned())
}

pub fn checked_time_zone(raw: &str, path: &str) -> Result<String, ToolError> {
    let value = js::trim(raw);
    if !is_full_time_zone_name(value) {
        return Err(invalid(path, TIME_ZONE_WANTED));
    }
    Ok(value.to_owned())
}

pub fn checked_address(raw: &Value, path: &str) -> Result<Value, ToolError> {
    let lines: Vec<Value> = raw
        .get("lines")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |l| l.iter().filter_map(Value::as_str).map(js::trim).filter(|l| !l.is_empty()).map(|l| Value::String(l.to_owned())).collect());
    if lines.is_empty() {
        return Err(invalid(format!("{path}.lines"), "An address needs at least one line."));
    }
    let given = raw.get("country").and_then(Value::as_str).unwrap_or("");
    let country = js::trim(given).to_uppercase();
    if !(country.len() == 2 && country.bytes().all(|b| b.is_ascii_uppercase())) {
        return Err(invalid(format!("{path}.country"), format!("\"{given}\" is not a country code; give two letters, such as FR.")));
    }
    let text = |key: &str| match raw.get(key).and_then(Value::as_str) {
        None => Value::Null,
        Some(v) if js::trim(v).is_empty() => Value::Null,
        Some(v) => Value::String(js::trim(v).to_owned()),
    };
    let mut out = Map::new();
    out.insert("lines".into(), Value::Array(lines));
    out.insert("city".into(), Value::String(js::trim(raw.get("city").and_then(Value::as_str).unwrap_or("")).to_owned()));
    out.insert("region".into(), text("region"));
    out.insert("postalCode".into(), text("postalCode"));
    out.insert("country".into(), Value::String(country));
    Ok(Value::Object(out))
}

pub fn text(value: Option<&Value>) -> Option<String> {
    let trimmed = js::trim(value?.as_str()?);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}
