// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::Value;

pub const ASSISTANT_FILE_LIMIT_BYTES: f64 = 25.0 * 1024.0 * 1024.0;
pub const ASSISTANT_CHAT_FILES_LIMIT_BYTES: f64 = 50.0 * 1024.0 * 1024.0;
pub const ASSISTANT_MAX_MODEL_CALLS: i64 = 25;
pub const DISPATCH_CODE_TRIES: i64 = 3;

pub fn is_uuid_text(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| if [8, 13, 18, 23].contains(&i) { *c == b'-' } else { c.is_ascii_hexdigit() })
}

pub fn object_id_of(result: &Value) -> Option<String> {
    let id = result.as_object().and_then(|o| o.get("id")).and_then(Value::as_str)?;
    is_uuid_text(id).then(|| id.to_owned())
}

fn own_name(value: &Value) -> Option<String> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty() && !is_uuid_text(text));
    let person = [text("firstName"), text("lastName")].into_iter().flatten().collect::<Vec<_>>().join(" ");
    ["name", "title", "label"].iter().find_map(|key| text(key)).map(str::to_owned).or_else(|| Some(person).filter(|name| !name.is_empty())).or_else(|| ["email", "phone"].iter().find_map(|key| text(key)).map(str::to_owned))
}

pub fn named_in(result: &Value) -> Option<String> {
    own_name(result).or_else(|| result.as_object()?.values().find_map(own_name))
}

pub fn about_in(input: &Value) -> Option<String> {
    ["id", "recordId", "contactId"].iter().find_map(|key| input.get(key)?.as_str().map(str::to_owned)).or_else(|| own_name(input))
}
