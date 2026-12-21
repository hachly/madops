// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::json::JsonObject;
use serde_json::{Value, json};

use crate::signed::{read_claims, sign_claims};

pub const TOOL_LINK_PATH: &str = "/l/";

#[derive(Clone, Debug, PartialEq)]
pub struct ToolLink {
    pub tool: String,
    pub input: JsonObject,
    pub sub_account_id: Option<String>,
    pub expires_at: f64,
}

pub fn tool_link_path(key: &[u8], link: &ToolLink) -> String {
    let claims = json!({ "t": link.tool, "i": link.input, "s": link.sub_account_id, "x": madops_base_core::json::num(link.expires_at) });
    format!("{TOOL_LINK_PATH}{}", sign_claims(key, &claims))
}

fn claims_of(key: &[u8], token: &str) -> Option<ToolLink> {
    let claims = read_claims(key, token)?;
    let c = claims.as_object()?;
    let tool = c.get("t")?.as_str()?;
    let input = c.get("i")?.as_object()?;
    let sub_account_id = match c.get("s") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        _ => return None,
    };
    let expires_at = c.get("x")?.as_f64()?;
    Some(ToolLink { tool: tool.to_owned(), input: input.clone(), sub_account_id, expires_at })
}

pub fn read_tool_link(key: &[u8], token: &str, now: i64) -> Option<ToolLink> {
    claims_of(key, token).filter(|link| link.expires_at >= now as f64)
}

pub fn tool_link_expired(key: &[u8], token: &str, now: i64) -> bool {
    claims_of(key, token).is_some_and(|link| link.expires_at < now as f64)
}
