// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::error::Error;
use madops_base::kit::untrusted_in;
use serde_json::{Map, Value, json};

pub fn str_of(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

pub fn is_object(value: &Value) -> bool {
    value.is_object()
}

pub async fn read(ctx: &Ctx, tool: &str, input: Value) -> Result<Map<String, Value>, Error> {
    match ctx.tools().call(tool, input).await? {
        CallResult::Ok { data: Value::Object(map), .. } => Ok(map),
        CallResult::Ok { .. } => Ok(Map::new()),
        CallResult::Err(error) => Err(error.into()),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attachment {
    pub file_id: Option<String>,
    pub file_name: String,
    pub content_type: String,
    pub size_bytes: f64,
    pub blocked: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub id: String,
    pub untrusted: bool,
    pub direction: String,
    pub kind: String,
    pub status: String,
    pub body: String,
    pub at: String,
    pub attachments: Vec<Attachment>,
}

pub async fn messages_of(ctx: &Ctx, conversation_id: &str) -> Result<Vec<Said>, Error> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..20 {
        let mut ask = json!({ "conversationId": conversation_id, "limit": 100 });
        if let Some(cursor) = &cursor {
            ask["cursor"] = json!(cursor);
        }
        let data = read(ctx, "conversations.messages.list", ask).await?;
        for m in data.get("messages").and_then(Value::as_array).into_iter().flatten() {
            if !is_object(m) {
                continue;
            }
            out.push(Said {
                id: str_of(&m["id"]),
                untrusted: !untrusted_in(&json!([m])).is_empty(),
                direction: str_of(&m["direction"]),
                kind: str_of(&m["kind"]),
                status: str_of(&m["status"]),
                body: str_of(&m["body"]),
                at: str_of(&m["at"]),
                attachments: m["attachments"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|a| is_object(a))
                    .map(|a| Attachment {
                        file_id: a["fileId"].as_str().map(str::to_owned),
                        file_name: str_of(&a["fileName"]),
                        content_type: str_of(&a["contentType"]),
                        size_bytes: a["sizeBytes"].as_f64().unwrap_or(0.0),
                        blocked: a["blocked"] == Value::Bool(true),
                    })
                    .collect(),
            });
        }
        cursor = data.get("cursor").and_then(Value::as_str).map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    let skip = out.len().saturating_sub(200);
    Ok(out.split_off(skip))
}

const NOT_SAID: [&str; 4] = ["scheduled", "cancelled", "blocked", "failed"];

pub async fn conversation_said(ctx: &Ctx, conversation_id: &str, most: usize) -> Result<Vec<Said>, Error> {
    let mut said: Vec<Said> = messages_of(ctx, conversation_id)
        .await?
        .into_iter()
        .filter(|m| m.kind != "comment" && !NOT_SAID.contains(&m.status.as_str()) && !madops_base::shared::js::trim(&m.body).is_empty())
        .collect();
    let skip = said.len().saturating_sub(most);
    Ok(said.split_off(skip))
}

pub fn said_text(said: &[Said]) -> String {
    said.iter().map(|m| format!("{}: {}", if m.direction == "inbound" { "Contact" } else { "Business" }, spoken_text(&m.body))).collect::<Vec<_>>().join("\n")
}

pub async fn conversation_lines(ctx: &Ctx, conversation_id: &str, most: usize) -> Result<(String, Vec<String>), Error> {
    let said = conversation_said(ctx, conversation_id, most).await?;
    Ok((said_text(&said), said.iter().filter(|m| m.untrusted).map(|m| m.id.clone()).collect()))
}

pub fn latest_asked(said: &[Said]) -> String {
    let last_business = said.iter().rposition(|m| m.direction != "inbound");
    let after: Vec<&Said> = match last_business {
        Some(i) if i + 1 < said.len() => said[i + 1..].iter().collect(),
        _ => said.iter().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect(),
    };
    after.iter().map(|m| madops_base::shared::js::trim(&m.body).to_owned()).collect::<Vec<_>>().join("\n")
}

pub fn spoken_text(body: &str) -> String {
    let body = madops_base::shared::js::trim(body).replace('<', "‹").replace('>', "›");
    body.split('\n')
        .map(|line| madops_base::shared::js::trim(line.strip_suffix('\r').unwrap_or(line)))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n  | ")
}
