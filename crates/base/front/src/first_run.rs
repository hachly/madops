// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue};
use madops_base_core::db::Database;
use madops_base_core::error::Error;
use reqwest::Url;
use serde_json::{Map, Value, json};

use crate::Incoming;
use crate::compose::Composed;
use crate::config::Config;
use crate::install::{ensure_install, wake_hosts};
use crate::rest::{OPERATION_ID_HEADER, rest_route};

struct Answer {
    ok: bool,
    status: u16,
    data: Map<String, Value>,
    code: Option<String>,
}

async fn call(composed: &Composed, host: &str, tool: &str, input: Value) -> Result<Answer, Error> {
    let Some(found) = composed.registry.get(tool) else { return Err(Error::other(format!("first run: {tool} is not composed here"))) };
    let route = rest_route(&found);
    let url = Url::parse(&format!("https://{host}{}", route.path)).map_err(|e| Error::other(format!("Invalid URL: {e}")))?;
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    if let (Ok(name), Ok(id)) = (axum::http::HeaderName::from_bytes(OPERATION_ID_HEADER.as_bytes()), HeaderValue::from_str(&uuid::Uuid::new_v4().to_string())) {
        headers.insert(name, id);
    }
    let request = Incoming { method: route.method, url, headers, peer: None, body: Some(Bytes::from(madops_base_core::json::stringify(&input))) };
    let response = composed.front.answer(request).await;
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    let data = match body.get("data") {
        Some(Value::Object(data)) => data.clone(),
        _ => Map::new(),
    };
    let code = body.get("error").and_then(|e| e.get("code")).and_then(Value::as_str).map(str::to_owned);
    Ok(Answer { ok: (200..300).contains(&status), status, data, code })
}

fn trimmed(value: Option<&str>) -> String {
    crate::log::js_trim(value.unwrap_or("")).to_owned()
}

pub async fn first_run(composed: &Composed, config: &Config) -> Result<&'static str, Error> {
    let name = trimmed(config.env("MADOS_FIRST_RUN_AGENCY"));
    if name.is_empty() {
        return Ok("skipped");
    }
    let owner_email = trimmed(config.env("MADOS_FIRST_RUN_OWNER_EMAIL"));
    let password = config.env("MADOS_FIRST_RUN_OWNER_PASSWORD").unwrap_or("").to_owned();
    let app_host = trimmed(config.env("MADOS_FIRST_RUN_APP_HOST").or(config.app_hosts.first().map(String::as_str))).to_lowercase();
    if owner_email.is_empty() || password.is_empty() || app_host.is_empty() {
        return Err(Error::other("first run: MADOS_FIRST_RUN_OWNER_EMAIL, MADOS_FIRST_RUN_OWNER_PASSWORD and MADOS_FIRST_RUN_APP_HOST are needed with MADOS_FIRST_RUN_AGENCY"));
    }
    let setup_token = trimmed(config.env("MADOS_SETUP_TOKEN"));
    if setup_token.is_empty() || config.setup_token_sha256.is_none() {
        return Ok("closed");
    }
    let others = {
        let db = Database::borrow(&composed.platform.database.migrator).await?;
        db.query("SELECT 1 FROM accounts WHERE kind <> 'install' LIMIT 1", &[]).await?
    };
    if !others.is_empty() {
        return Ok("closed");
    }

    ensure_install(composed, &app_host).await?;

    let first = call(composed, &app_host, "accounts.first-run", json!({ "name": name, "ownerEmail": owner_email, "setupToken": setup_token })).await?;
    if !first.ok {
        if matches!(first.code.as_deref(), Some("unknown_tool" | "not_found")) {
            return Ok("closed");
        }
        return Err(Error::other(format!("first run: accounts.first-run answered {} {}", first.status, first.code.unwrap_or_default())));
    }
    let link = match first.data.get("invitationLink") {
        Some(Value::String(link)) => link.clone(),
        _ => String::new(),
    };
    let Ok(at) = Url::parse(&link) else { return Err(Error::other("first run: accounts.first-run gave no invitation link")) };
    let Some(token) = at.query_pairs().find(|(k, _)| k == "token").map(|(_, v)| v.into_owned()).filter(|t| !t.is_empty()) else {
        return Err(Error::other("first run: the invitation link carries no token"));
    };
    wake_hosts(composed).await?;
    let at_host = madops_base_identity::request::js_host(&at);
    let accepted = call(composed, &at_host, "auth.invitations.accept", json!({ "token": token, "password": password })).await?;
    if !accepted.ok {
        return Err(Error::other(format!(
            "first run: accepting the Owner's invitation on the Agency's host answered {} {}",
            accepted.status,
            accepted.code.unwrap_or_default()
        )));
    }
    Ok("done")
}
