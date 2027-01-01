// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::{Error, ToolError};
use madops_base::js::encode_uri_component;
use madops_base::json::JsonObject;
use madops_base::seams::networks::{Call, Method, str as text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::ABOUT;
use crate::hub::Hub;
use crate::provider::{bearer, slow_down};

pub const VERSION: (&str, &str) = ("notion-version", "2026-12-01");
const MOST_BYTES: usize = 16 * 1024 * 1024;
const MOST_PAGES: usize = 20;
const MAKING_MS: u64 = 60_000;

#[derive(Clone, Serialize, Deserialize)]
pub struct Database {
    pub id: String,
    pub name: String,
}

enum Heard {
    Good(Value),
    TokenRefused,
    Refused { status: u16, says: Value },
}

async fn ask(hub: &Hub, token: &str, method: Method, path: &str, json: Option<Value>, timeout_ms: Option<u64>) -> Result<Heard, Error> {
    let mut call = bearer(Call::new(method, format!("https://api.notion.com/v1/{path}")), token);
    call.json = json;
    call.timeout_ms = timeout_ms;
    call.max_bytes = Some(MOST_BYTES);
    let answer = hub.call(call).await?;
    let says = answer.json();
    Ok(match answer.status {
        200 => Heard::Good(says),
        401 => Heard::TokenRefused,
        429 if says["code"] == "public_api_request_blocked" => Heard::Refused { status: 429, says },
        429 | 529 => return Err(slow_down(ABOUT.name, &answer)),
        status => Heard::Refused { status, says },
    })
}

fn unwell(error: Error) -> Error {
    match error {
        Error::Tool(_) => error,
        _ => ToolError::internal("Notion is not answering. Try again shortly.").into(),
    }
}

async fn look(hub: &Hub, token: &str, method: Method, path: &str, json: Option<Value>) -> Result<Option<Result<Value, u16>>, Error> {
    match ask(hub, token, method, path, json, None).await.map_err(unwell)? {
        Heard::Good(body) => Ok(Some(Ok(body))),
        Heard::TokenRefused => Ok(None),
        Heard::Refused { status: status @ (403 | 404), .. } => Ok(Some(Err(status))),
        Heard::Refused { status, .. } => Err(unwell(Error::other(format!("Notion answered HTTP {status}.")))),
    }
}

fn database(found: &Value) -> Option<Database> {
    let id = text(&found["id"])?;
    let name: String = found["title"].as_array().into_iter().flatten().filter_map(|part| part["plain_text"].as_str()).collect();
    let name = if name.trim().is_empty() { "Untitled".to_owned() } else { name.trim().to_owned() };
    (found["in_trash"] != true).then(|| Database { id: id.to_owned(), name })
}

pub async fn databases(hub: &Hub, token: &str) -> Result<Option<Vec<Database>>, Error> {
    let mut all = Vec::new();
    let mut asked = json!({"filter": {"property": "object", "value": "data_source"}, "page_size": 100});
    for _ in 0..MOST_PAGES {
        let Some(found) = look(hub, token, Method::Post, "search", Some(asked.clone())).await? else { return Ok(None) };
        let found = found.map_err(|status| unwell(Error::other(format!("Notion answered HTTP {status}."))))?;
        all.extend(found["results"].as_array().into_iter().flatten().filter_map(database));
        let Some(next) = text(&found["next_cursor"]).filter(|_| found["has_more"] == true) else { break };
        asked["start_cursor"] = next.into();
    }
    Ok(Some(all))
}

pub async fn source(hub: &Hub, token: &str, id: &str) -> Result<Option<Option<(Database, Value)>>, Error> {
    let found = look(hub, token, Method::Get, &format!("data_sources/{}", encode_uri_component(id)), None).await?;
    Ok(found.map(|found| found.ok().and_then(|found| Some((database(&found)?, found)))))
}

pub async fn add_page(hub: &Hub, token: &str, source: &Database, properties: JsonObject) -> Result<Option<String>, Error> {
    let page = json!({"parent": {"type": "data_source_id", "data_source_id": source.id}, "properties": properties});
    let (status, says) = match ask(hub, token, Method::Post, "pages", Some(page), Some(MAKING_MS)).await? {
        Heard::Good(page) => return Ok(Some(link(&page))),
        Heard::TokenRefused => return Ok(None),
        Heard::Refused { status, says } => (status, says),
    };
    if let Some(made) = text(&says["additional_data"]["committed_resource_id"]) {
        return Ok(Some(link(&json!({"id": made}))));
    }
    let why = text(&says["message"]).unwrap_or("it did not say why").trim_end_matches('.');
    Err(match status {
        409 => ToolError::internal("Notion was busy with another change and added nothing. Try again shortly.").into(),
        403 => ToolError::invalid("Notion does not let us add pages to this database. Connect Notion again and allow adding content.").setup_problem().into(),
        404 => gone(Some(&source.name)),
        400..=499 => ToolError::invalid(format!("Notion refused the page: {why}.")).setup_problem().into(),
        _ => Error::other(format!("Notion's pages answered HTTP {status}: {why}.")),
    })
}

pub fn gone(name: Option<&str>) -> Error {
    let named = name.map_or_else(|| "this database".to_owned(), |name| format!("the database \"{name}\""));
    let message = format!("Notion no longer shows us {named}: it was deleted, or our access to it was taken away.");
    ToolError::invalid(format!("{message} Share it again in the Notion settings, or choose another in this step.")).with_field(ABOUT.places.key, message).setup_problem().into()
}

fn link(page: &Value) -> String {
    let id = page["id"].as_str().unwrap_or_default().replace('-', "");
    text(&page["url"]).filter(|url| url.starts_with("https://")).map_or_else(|| format!("https://www.notion.so/{id}"), str::to_owned)
}

pub async fn revoke(hub: &Hub, token: &str) -> Result<u16, Error> {
    Ok(hub.call_as_app("https://api.notion.com/v1/oauth/revoke", &[("token", token)]).await?.status)
}

pub async fn still_good(hub: &Hub, token: &str) -> Result<bool, Error> {
    let answer = hub.call_as_app("https://api.notion.com/v1/oauth/introspect", &[("token", token)]).await?;
    if matches!(answer.status, 429 | 529) {
        return Err(slow_down(ABOUT.name, &answer));
    }
    answer.json()["active"].as_bool().filter(|_| answer.status == 200).ok_or_else(|| Error::other(format!("Notion's introspect answered HTTP {}.", answer.status)))
}
