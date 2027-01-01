// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use serde_json::{Map, Value};

pub use madops_base_core::bearer::credential_of;

fn with_other_forms(keys: &[String]) -> BTreeSet<String> {
    let shown_twice = |key: &str| match key {
        "email" => Some("emails"),
        "emails" => Some("email"),
        "phone" => Some("phones"),
        "phones" => Some("phone"),
        _ => None,
    };
    let told_of = |key: &str| -> &'static [&'static str] {
        match key {
            "email" | "emails" => &["emailStatus", "emailCheckedAt", "unconfirmed"],
            "phone" | "phones" => &["unconfirmed"],
            "value" => &["weightedValue"],
            "expectedCloseDate" => &["closeDateSlips", "closeDateSlipDays", "closeDateLast"],
            "closedOn" => &["statusChangedAt", "daysToWin", "daysSinceStatusChange"],
            "statusChangedAt" => &["daysSinceStatusChange"],
            _ => &[],
        }
    };
    let mut out = BTreeSet::new();
    for key in keys {
        out.insert(key.clone());
        if let Some(other) = shown_twice(key) {
            out.insert(other.to_owned());
        }
    }
    for key in out.clone() {
        for told in told_of(&key) {
            out.insert((*told).to_owned());
        }
    }
    out
}

const RECORD_IDENTITY: [&str; 12] = ["id", "version", "kind", "objectId", "ownerId", "followerIds", "tags", "fields", "autoCreated", "contactCount", "createdAt", "deletedAt"];

pub fn hidden_in_records(data: &Value, hidden_fields: &[String]) -> (Vec<String>, Value) {
    let hidden = with_other_forms(hidden_fields);
    let mut found = Vec::new();
    fn walk(value: &Value, path: &str, hidden: &BTreeSet<String>, found: &mut Vec<String>) -> Value {
        match value {
            Value::Array(items) => Value::Array(items.iter().enumerate().map(|(i, item)| walk(item, &format!("{path}[{i}]"), hidden, found)).collect()),
            Value::Object(object) => {
                let record = object.get("id").is_some_and(Value::is_string) && object.get("fields").is_some_and(Value::is_object);
                let mut out = Map::new();
                for (key, inner) in object {
                    if record && hidden.contains(key) && !RECORD_IDENTITY.contains(&key.as_str()) {
                        found.push(format!("{path}.{key}"));
                        continue;
                    }
                    if record && key == "fields" {
                        if let Some(fields_in) = inner.as_object() {
                            let mut fields = Map::new();
                            for (field, field_value) in fields_in {
                                if hidden.contains(field) {
                                    found.push(format!("{path}.fields.{field}"));
                                } else {
                                    fields.insert(field.clone(), walk(field_value, &format!("{path}.fields.{field}"), hidden, found));
                                }
                            }
                            out.insert(key.clone(), Value::Object(fields));
                            continue;
                        }
                    }
                    out.insert(key.clone(), walk(inner, &format!("{path}.{key}"), hidden, found));
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    }
    let kept = walk(data, "$", &hidden, &mut found);
    let kept = if found.is_empty() { data.clone() } else { kept };
    (found, kept)
}
