// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::z::{self, Schema};
use serde_json::{Value, json};

fn text() -> Schema {
    z::string().trim().min(1).max(80)
}

pub fn keyword() -> Schema {
    z::object([("text", text()), ("matchType", z::enumeration(&["broad", "phrase", "exact"]))])
}

pub fn set_keyword() -> Schema {
    z::union(vec![text(), keyword().extend([("negative", z::boolean().default(json!(false)))])])
}

pub fn stored_keyword(k: &Value) -> Value {
    match k {
        Value::Object(o) if o.get("matchType").and_then(Value::as_str) == Some("broad") && o.get("negative").and_then(Value::as_bool) != Some(true) => {
            o.get("text").cloned().unwrap_or(Value::Null)
        }
        other => other.clone(),
    }
}

pub fn keyword_criteria(inputs: &[Value]) -> Vec<Value> {
    let mut order: Vec<String> = Vec::new();
    let mut unique: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    for input in inputs {
        let (raw, match_type, negative) = match input {
            Value::String(s) => (s.clone(), "broad".to_owned(), false),
            Value::Object(o) => (
                o.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
                o.get("matchType").and_then(Value::as_str).unwrap_or_default().to_owned(),
                o.get("negative").and_then(Value::as_bool) == Some(true),
            ),
            _ => continue,
        };
        let text = crate::objects::js_trim(&raw);
        if text.is_empty() {
            continue;
        }
        let key = madops_base::json::stringify(&json!([text.to_lowercase(), match_type, negative]));
        if !unique.contains_key(&key) {
            order.push(key.clone());
        }
        unique.insert(key, json!({ "text": text, "matchType": match_type, "negative": negative }));
    }
    order.into_iter().filter_map(|k| unique.remove(&k)).collect()
}
