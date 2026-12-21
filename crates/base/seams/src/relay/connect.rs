// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base_core::json::stringify;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::fetch::{FetchRequest, RelayFetch};
use super::protocol::RelayKey;

pub const RELAY_CONNECT_PATH: &str = "/connect";
pub const RELAY_EXCHANGE_PATH: &str = "/v1/connect/exchange";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connected {
    pub install_id: String,
    pub key: RelayKey,
    pub level: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExchangeError {
    ConnectRefused(String),
    Failed(String),
}

impl ExchangeError {
    pub fn name(&self) -> &str {
        match self {
            Self::ConnectRefused(_) => "ConnectRefused",
            Self::Failed(_) => "Error",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::ConnectRefused(reason) | Self::Failed(reason) => reason,
        }
    }
}

impl std::fmt::Display for ExchangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ExchangeError {}

pub fn pkce_challenge(verifier: &str) -> String {
    let ascii: Vec<u8> = verifier.encode_utf16().map(|unit| (unit & 0xff) as u8).collect();
    URL_SAFE_NO_PAD.encode(Sha256::digest(&ascii))
}

fn under(relay: &str, path: &str) -> String {
    format!("{}{path}", relay.trim_end_matches('/'))
}

pub struct ConnectAsk<'a> {
    pub redirect_uri: &'a str,
    pub state: &'a str,
    pub verifier: &'a str,
}

pub fn connect_address(relay: &str, ask: &ConnectAsk<'_>) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("redirect_uri", ask.redirect_uri)
        .append_pair("state", ask.state)
        .append_pair("code_challenge", &pkce_challenge(ask.verifier))
        .append_pair("code_challenge_method", "S256")
        .finish();
    format!("{}?{query}", under(relay, RELAY_CONNECT_PATH))
}

pub struct ExchangeAsk<'a> {
    pub relay: &'a str,
    pub fetch: &'a dyn RelayFetch,
    pub code: &'a str,
    pub verifier: &'a str,
    pub redirect_uri: &'a str,
}

pub async fn exchange_code(ask: ExchangeAsk<'_>) -> Result<Connected, ExchangeError> {
    let body = stringify(&json!({ "code": ask.code, "code_verifier": ask.verifier, "redirect_uri": ask.redirect_uri }));
    let request = FetchRequest::new("POST", under(ask.relay, RELAY_EXCHANGE_PATH), vec![("content-type".to_owned(), "application/json".to_owned())], Some(body.as_bytes()));
    let response = ask.fetch.fetch(request).await.map_err(|e| ExchangeError::Failed(e.to_string()))?;
    let answer = serde_json::from_str::<Value>(&response.body).unwrap_or(Value::Null);
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    if response.status == 400
        && let Some(reason) = text(answer.get("reason"))
    {
        return Err(ExchangeError::ConnectRefused(reason));
    }
    let key = answer.get("key");
    match (response.status, text(answer.get("install_id")), text(key.and_then(|k| k.get("id"))), text(key.and_then(|k| k.get("secret"))), text(answer.get("level"))) {
        (200, Some(install_id), Some(id), Some(secret), Some(level)) => Ok(Connected { install_id, key: RelayKey { id, secret }, level }),
        (status, ..) => Err(ExchangeError::Failed(format!("The relay answered {status} with no key."))),
    }
}

pub fn redirect_allowed(redirect_uri: &str) -> bool {
    let Ok(url) = url::Url::parse(redirect_uri) else { return false };
    if !url.username().is_empty() || url.password().is_some_and(|p| !p.is_empty()) || url.fragment().is_some_and(|f| !f.is_empty()) || redirect_uri.contains('#') {
        return false;
    }
    if url.scheme() == "https" {
        return true;
    }
    let host = url.host_str().unwrap_or("");
    url.scheme() == "http" && (host == "localhost" || host == "127.0.0.1" || host == "[::1]" || host.ends_with(".localhost"))
}
