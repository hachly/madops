// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::Value;

pub fn grounded_answer_id(call: &Value) -> Option<String> {
    if call.get("tool").and_then(Value::as_str) != Some("ai.web.search") || call.get("ok") != Some(&Value::Bool(true)) {
        return None;
    }
    let result = call.get("result").filter(|r| r.is_object() || r.is_array())?;
    let id = result.get("groundedAnswerId").and_then(Value::as_str)?;
    madops_base::z::uuid().parse_opt(Some(&Value::String(id.to_owned()))).ok().map(|_| id.to_owned())
}

pub fn kept(result: &Value) -> Value {
    let mut result = result.clone();
    if let Some(fields) = result.as_object_mut().filter(|r| r.contains_key("groundedAnswerId")) {
        fields.retain(|key, _| key != "answer");
    }
    result
}
