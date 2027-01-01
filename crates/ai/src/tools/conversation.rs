// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{CallResult, Ctx};
use madops_base::error::{Error, ErrorCode};
use madops_base::kit::untrusted_in;
use madops_base::shared::person_name::{one_line, quote};
use serde_json::{Map, Value, json};

use crate::files::{given, readable};
use crate::ports::ModelFile;
use crate::tools::media::AI_MEDIA_LIMIT_BYTES;

const MOST_FILES: usize = 10;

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

pub async fn entries_of(ctx: &Ctx, conversation_id: &str, most: usize) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    while out.len() < most {
        let mut ask = json!({ "conversationId": conversation_id, "sort": "newest", "limit": (most - out.len()).min(200) });
        if let Some(cursor) = &cursor {
            ask["cursor"] = json!(cursor);
        }
        let page = read(ctx, "conversations.messages.list", ask).await?;
        out.extend(page.get("messages").and_then(Value::as_array).into_iter().flatten().cloned());
        cursor = page.get("cursor").and_then(Value::as_str).map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    out.reverse();
    Ok(out)
}

pub fn words_of(message: &Value) -> String {
    let (body, answered, shared) = (str_of(&message["body"]), &message["inReplyTo"], &message["shared"]);
    let answers = answered["quote"].as_str().filter(|_| answered["kind"] == "message" && !madops_base::shared::js::trim(&body).is_empty()).map(|said| ("answers", said));
    let from = match shared["kind"].as_str() {
        Some("page") => Some("on the page"),
        Some("product") => Some("about the product"),
        Some("referral") => Some("came from the link"),
        Some("post") => Some("shared the post"),
        Some("reel") => Some("shared the reel"),
        _ => None,
    };
    let notes = answers.into_iter().chain(from.zip(shared["title"].as_str().or(shared["url"].as_str()))).filter(|(_, said)| !one_line(said).is_empty()).map(|(what, said)| format!("[{what} {}]", quote(said)));
    notes.chain(Some(body).filter(|body| !body.is_empty())).collect::<Vec<_>>().join(" ")
}

pub async fn messages_of(ctx: &Ctx, conversation_id: &str) -> Result<Vec<Said>, Error> {
    let entries = entries_of(ctx, conversation_id, 200).await?;
    Ok(entries
        .iter()
        .map(|m| Said {
            id: str_of(&m["id"]),
            untrusted: !untrusted_in(&json!([m])).is_empty(),
            direction: str_of(&m["direction"]),
            kind: str_of(&m["kind"]),
            status: str_of(&m["status"]),
            body: words_of(m),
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
        })
        .collect())
}

const NOT_SAID: [&str; 5] = ["scheduled", "cancelled", "blocked", "failed", "undelivered"];

pub async fn conversation_said(ctx: &Ctx, conversation_id: &str, most: usize) -> Result<Vec<Said>, Error> {
    let mut said: Vec<Said> = messages_of(ctx, conversation_id)
        .await?
        .into_iter()
        .filter(|m| m.kind != "comment" && !NOT_SAID.contains(&m.status.as_str()) && !(madops_base::shared::js::trim(&m.body).is_empty() && m.attachments.is_empty()))
        .collect();
    let skip = said.len().saturating_sub(most);
    Ok(said.split_off(skip))
}

pub fn said_text(said: &[Said]) -> String {
    said.iter()
        .map(|m| {
            let files = m.attachments.iter().map(|a| format!("[sent the file \"{}\"]", spoken_text(&a.file_name)));
            let words = Some(spoken_text(&m.body)).filter(|w| !w.is_empty()).into_iter().chain(files).collect::<Vec<_>>().join(" ");
            format!("{}: {words}", if m.direction == "inbound" { "Contact" } else { "Business" })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn unanswered(said: &[Said]) -> &[Said] {
    &said[said.iter().rposition(|m| m.direction != "inbound").map_or(0, |i| i + 1)..]
}

pub async fn files_of(ctx: &Ctx, said: &[Said]) -> Result<(Vec<ModelFile>, Vec<String>), Error> {
    let (mut files, mut missing) = (Vec::new(), Vec::new());
    for a in said.iter().flat_map(|m| &m.attachments) {
        let why = if a.blocked {
            "it was blocked as unsafe"
        } else if !readable(&a.file_name, &a.content_type) {
            "AI can't read this type of file"
        } else if a.size_bytes > AI_MEDIA_LIMIT_BYTES as f64 {
            "it is over the 20 MB AI reads"
        } else if files.len() == MOST_FILES {
            "there are too many files"
        } else if let Some(content) = content_of(ctx, a).await? {
            files.extend(given(&a.file_name, &a.content_type, &content));
            continue;
        } else {
            "it is gone, or may not be opened"
        };
        missing.push(format!("The file \"{}\" was not read: {why}.", spoken_text(&a.file_name)));
    }
    Ok((files, missing))
}

async fn content_of(ctx: &Ctx, file: &Attachment) -> Result<Option<String>, Error> {
    let Some(id) = &file.file_id else { return Ok(None) };
    match read(ctx, "records.files.content", json!({ "fileId": id })).await {
        Ok(found) => Ok(found.get("contentBase64").map(str_of)),
        Err(error) if error.as_tool().is_some_and(|e| e.code != ErrorCode::Internal) => Ok(None),
        Err(error) => Err(error),
    }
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
