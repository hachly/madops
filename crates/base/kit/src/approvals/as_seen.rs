// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::json::{JsonObject, same_value};
use madops_base_core::visibility::RecordVisibility;
use madops_base_roles::{Visibility, without_hidden_fields};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct ApprovalReader {
    pub principal_kind: String,
    pub principal_id: String,
    pub visibility: Option<RecordVisibility>,
}

fn text<'a>(approval: &'a JsonObject, key: &str) -> Option<&'a str> {
    approval.get(key).and_then(Value::as_str)
}

fn requested_by<'a>(approval: &'a JsonObject, key: &str) -> Option<&'a str> {
    approval.get("requestedBy").and_then(|r| r.get(key)).and_then(Value::as_str)
}

fn acting_user(approval: &JsonObject) -> Option<String> {
    if let Some(on_behalf_of) = text(approval, "onBehalfOf") {
        return Some(on_behalf_of.to_owned());
    }
    if requested_by(approval, "kind") == Some("user") { requested_by(approval, "id").map(str::to_owned) } else { None }
}

pub fn sees_records_of(approval: &JsonObject, visibility: Option<&RecordVisibility>) -> bool {
    let Some(visibility) = visibility else { return false };
    if !visibility.only_assigned {
        return true;
    }
    visibility.viewer_id.is_some() && acting_user(approval) == visibility.viewer_id
}

fn without_hidden(visibility: &Visibility, value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(|item| without_hidden(visibility, item)).collect()),
        Value::Object(map) => Value::Object(without_hidden_fields(visibility, map).into_iter().map(|(key, item)| {
            let kept = without_hidden(visibility, &item);
            (key, kept)
        }).collect()),
        other => other.clone(),
    }
}

fn blank_description(amount: &Value) -> Value {
    match amount {
        Value::Object(map) => {
            let mut out = map.clone();
            out.insert("description".into(), Value::String(String::new()));
            Value::Object(out)
        }
        other => other.clone(),
    }
}

pub fn approval_as_seen(approval: &JsonObject, reader: &ApprovalReader) -> JsonObject {
    if requested_by(approval, "kind") == Some(reader.principal_kind.as_str()) && requested_by(approval, "id") == Some(reader.principal_id.as_str()) {
        return approval.clone();
    }
    let withheld = |input: Value| -> JsonObject {
        let mut out = approval.clone();
        out.insert("input".into(), input);
        out.insert("inputHidden".into(), Value::Bool(true));
        let amount = blank_description(approval.get("amount").unwrap_or(&Value::Null));
        out.insert("amount".into(), amount);
        let covers = match approval.get("covers") {
            Some(Value::Object(covers)) => {
                let mut held = covers.clone();
                let amount = blank_description(covers.get("amount").unwrap_or(&Value::Null));
                held.insert("amount".into(), amount);
                Value::Object(held)
            }
            _ => Value::Null,
        };
        out.insert("covers".into(), covers);
        out
    };
    let Some(visibility) = reader.visibility.as_ref().filter(|v| sees_records_of(approval, Some(v))) else { return withheld(Value::Null) };
    if visibility.hidden_fields.is_empty() {
        return approval.clone();
    }
    let seen = Visibility { viewer_id: visibility.viewer_id.clone(), only_assigned: visibility.only_assigned, hidden_fields: visibility.hidden_fields.clone() };
    let given = approval.get("input").cloned().unwrap_or(Value::Null);
    let input = without_hidden(&seen, &given);
    if same_value(&input, &given) { approval.clone() } else { withheld(input) }
}
