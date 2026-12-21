// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::Engine;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use madops_base_core::error::ToolError;
use madops_base_core::json::stringify;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::helpers::js_date_parse;
use crate::util::invalid;

const URL_SAFE: GeneralPurpose = GeneralPurpose::new(&base64::alphabet::URL_SAFE, GeneralPurposeConfig::new().with_encode_padding(false).with_decode_padding_mode(DecodePaddingMode::Indifferent));

fn encode(text: &str) -> String {
    URL_SAFE.encode(text.as_bytes())
}

fn decode(raw: &str) -> Option<Value> {
    let bytes = URL_SAFE.decode(raw.trim_end_matches('=')).ok()?;
    serde_json::from_str(&String::from_utf8_lossy(&bytes)).ok()
}

pub fn list_key(parts: &Value) -> String {
    let digest = Sha256::digest(stringify(parts).as_bytes());
    URL_SAFE.encode(digest).chars().take(16).collect()
}

pub fn input_key(list: &str, input: &Value) -> String {
    let kept: Map<String, Value> = match input {
        Value::Object(map) => map.iter().filter(|(name, _)| *name != "cursor" && *name != "limit").map(|(k, v)| (k.clone(), v.clone())).collect(),
        _ => Map::new(),
    };
    list_key(&json!([list, Value::Object(kept)]))
}

fn safe_whole(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_f64()?;
    (n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 && n >= 0.0).then_some(n as i64)
}

pub fn read_cursor(raw: &str, key: &str) -> Result<i64, ToolError> {
    if let Some(cursor) = decode(raw) {
        if cursor.get("k").and_then(Value::as_str) == Some(key) {
            if let Some(offset) = safe_whole(cursor.get("o")) {
                return Ok(offset);
            }
        }
    }
    Err(invalid("cursor", "This cursor is not valid for this list: it came from another list, filter or sort. Ask for the first page again."))
}

pub fn write_cursor(offset: i64, key: &str) -> String {
    encode(&stringify(&json!({ "o": offset, "k": key })))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListAfter {
    pub at: String,
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListPosition {
    pub offset: i64,
    pub as_of: Option<String>,
    pub after: Option<ListAfter>,
    pub count: Option<i64>,
}

fn is_id_shaped(text: &str) -> bool {
    text.len() == 36 && text.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

pub fn read_position(raw: Option<&str>, key: &str) -> Result<ListPosition, ToolError> {
    let Some(raw) = raw else { return Ok(ListPosition::default()) };
    let offset = read_cursor(raw, key)?;
    let held = decode(raw).unwrap_or(Value::Null);
    let refused = || invalid("cursor", "This cursor is not valid for this list. Ask for the first page again.");
    let as_of = match held.get("t") {
        None | Some(Value::Null) => None,
        Some(Value::String(t)) if js_date_parse(t).is_some() => Some(t.clone()),
        Some(_) => return Err(refused()),
    };
    let mut position = ListPosition { offset, as_of, after: None, count: None };
    if let Some(a) = held.get("a") {
        let at = a.get("at").and_then(Value::as_str);
        let id = a.get("id").and_then(Value::as_str);
        match (at, id) {
            (Some(at), Some(id)) if js_date_parse(at).is_some() && is_id_shaped(id) => position.after = Some(ListAfter { at: at.to_owned(), id: id.to_owned() }),
            _ => return Err(refused()),
        }
    }
    if let Some(n) = held.get("n") {
        position.count = Some(safe_whole(Some(n)).ok_or_else(refused)?);
    }
    Ok(position)
}

pub fn write_position(offset: i64, key: &str, as_of: &str) -> String {
    encode(&stringify(&json!({ "o": offset, "k": key, "t": as_of })))
}

pub fn write_list_position(position: &ListPosition, key: &str) -> String {
    let mut out = Map::new();
    out.insert("o".into(), Value::from(position.offset));
    out.insert("k".into(), Value::from(key));
    out.insert("t".into(), position.as_of.clone().map_or(Value::Null, Value::String));
    if let Some(after) = &position.after {
        out.insert("a".into(), json!({ "at": after.at, "id": after.id }));
    }
    if let Some(count) = position.count {
        out.insert("n".into(), Value::from(count));
    }
    encode(&stringify(&Value::Object(out)))
}

pub fn list_counting(count: Option<bool>) -> bool {
    count == Some(false)
}
