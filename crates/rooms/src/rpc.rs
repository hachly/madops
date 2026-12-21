// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::time::Duration;

use madops_base::clock::SharedClock;
use madops_base::front::http_client::{FetchError, FetchOptions, Response, fetch};
use madops_base::identity::{crypto::hmac_sha256, jwt::b64url};
use madops_base::ids::random_uuid;
use madops_base::json::{normalize_numbers, stringify};
use madops_base::seams::rooms::RoomAccess;
use madops_base::shared::js::{len16, slice};
use madops_base::urls;
use serde_json::{Value, json};
use tokio::time::sleep;

use crate::regions::{Regions, http_url, same_host};

pub struct Client {
    url: String,
    api_key: String,
    api_secret: String,
    clock: SharedClock,
    regions: Regions,
}

impl Client {
    pub fn new(url: &str, api_key: &str, api_secret: &str, clock: SharedClock) -> Self {
        Self {
            url: url.into(),
            api_key: api_key.into(),
            api_secret: api_secret.into(),
            clock,
            regions: Regions::default(),
        }
    }

    fn sign(&self, video: Value, subject: Option<&str>) -> String {
        let now = self.clock.now().div_euclid(1000);
        let ttl = if subject.is_some() { 7200 } else { 600 };
        let mut claims = json!({"video": video, "iss": self.api_key, "exp": now + ttl, "nbf": now});
        if let Some(identity) = subject {
            claims["sub"] = json!(identity);
        }
        let header = b64url(br#"{"alg":"HS256"}"#);
        let payload = b64url(stringify(&claims).as_bytes());
        let input = format!("{header}.{payload}");
        let signature = b64url(&hmac_sha256(self.api_secret.as_bytes(), input.as_bytes()));
        format!("{input}.{signature}")
    }

    pub fn join(&self, room: &str, identity: &str, access: RoomAccess) -> Result<String, String> {
        if identity.is_empty() {
            return Err("identity is required for join but not set".into());
        }
        let grant = match access {
            RoomAccess::Full => json!({
                "roomJoin": true, "room": room, "canPublish": true, "canSubscribe": true
            }),
            RoomAccess::Watch => json!({
                "roomJoin": true, "room": room, "canPublish": false, "canPublishSources": [],
                "canPublishData": true, "canSubscribe": true
            }),
        };
        Ok(self.sign(grant, Some(identity)))
    }

    pub async fn room(&self, method: &str, body: Value) -> Result<Value, String> {
        self.request("RoomService", method, body, json!({"roomCreate": true})).await
    }

    pub async fn egress(&self, method: &str, body: Value) -> Result<Value, String> {
        self.request("Egress", method, body, json!({"roomRecord": true})).await
    }

    async fn request(&self, service: &str, method: &str, body: Value, grant: Value) -> Result<Value, String> {
        let origin = http_url(&self.url).ok_or_else(|| "Invalid URL".to_owned())?;
        let path = format!("/twirp/livekit.{service}/{method}");
        let authorization = format!("Bearer {}", self.sign(grant, None));
        let headers = vec![
            ("Content-Type".into(), "application/json;charset=UTF-8".into()),
            ("User-Agent".into(), "livekit-server-sdk-node/2.19.2".into()),
            ("Authorization".into(), authorization.clone()),
            ("X-Livekit-Request-Id".into(), random_uuid()),
        ];
        let bytes = stringify(&body).into_bytes();
        let mut attempted = vec![origin.clone()];
        let mut regions = None;
        let cloud = origin.host_str().is_some_and(|host| host.ends_with(".livekit.cloud"));
        loop {
            let current = attempted.last().unwrap();
            let url = urls::join(current, &path).map_err(|_| "Invalid URL".to_owned())?;
            let result = fetch(
                url.as_str(),
                FetchOptions {
                    method: Some("POST".into()),
                    headers: headers.clone(),
                    body: Some(bytes.clone()),
                    timeout_ms: Some(10_000),
                    ..Default::default()
                },
            )
            .await;
            let retry = match &result {
                Ok(response) => response.status >= 500,
                Err(error) => *error != FetchError::Terminated,
            };
            if !retry || !cloud || attempted.len() == 3 {
                return answer(result);
            }
            let origins = match &regions {
                Some(list) => list,
                None => regions.insert(self.regions.get(&origin, &authorization, &self.clock).await),
            };
            let Some(next) = origins.iter().find(|next| !attempted.iter().any(|old| same_host(old, next))) else {
                return answer(result);
            };
            sleep(Duration::from_millis(200 << (attempted.len() - 1))).await;
            attempted.push(next.clone());
        }
    }
}

fn answer(result: Result<Response, FetchError>) -> Result<Value, String> {
    let response = result.map_err(|error| error.to_string())?;
    let text = response.text();
    if !(200..300).contains(&response.status) {
        let message = if response.header("content-type") == Some("application/json") {
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|body| {
                    body.get("msg").map(|msg| match msg {
                        Value::String(text) => text.clone(),
                        _ => stringify(msg),
                    })
                })
                .unwrap_or_else(|| "Unknown internal error".into())
        } else {
            text
        };
        return Err(message);
    }
    serde_json::from_str(&text)
        .map(normalize_numbers)
        .map_err(|error| json_error(&text, error))
}

fn json_error(text: &str, error: serde_json::Error) -> String {
    let line = error.line();
    let start = text.split_inclusive('\n').take(line.saturating_sub(1)).map(str::len).sum::<usize>();
    let at = if error.is_eof() {
        text.len()
    } else {
        start + error.column().saturating_sub(1)
    };
    let before = &text[..text.floor_char_boundary(at.min(text.len()))];
    let position = len16(before);
    let column = len16(before.rsplit('\n').next().unwrap_or_default()) + 1;
    let reason = error.to_string();
    let problem = match reason.split(" at line ").next().unwrap_or_default() {
        "key must be a string" | "EOF while parsing an object" if before.trim_end().ends_with('{') => "Expected property name or '}'",
        "key must be a string" | "trailing comma" if before.trim_end().ends_with(',') && text[before.len()..].starts_with('}') => {
            "Expected double-quoted property name"
        }
        "EOF while parsing a list" if before.trim_end().ends_with(['[', ',']) => return "Unexpected end of JSON input".into(),
        "EOF while parsing an object" if before.trim_end().ends_with(',') => "Expected double-quoted property name",
        "EOF while parsing an object" if before.trim_end().ends_with('"') && before.rfind(['{', ',']) > before.rfind(':') => {
            "Expected ':' after property name"
        }
        "expected `:`" => "Expected ':' after property name",
        "expected `,` or `}`" | "EOF while parsing an object" => "Expected ',' or '}' after property value",
        "expected `,` or `]`" | "EOF while parsing a list" => "Expected ',' or ']' after array element",
        "EOF while parsing a string" => "Unterminated string",
        "invalid number" if before.ends_with('-') => "No number after minus sign",
        "trailing characters" => {
            return format!("Unexpected non-whitespace character after JSON at position {position} (line {line} column {column})");
        }
        _ => {
            let Some(token) = text[before.len()..].chars().next() else {
                return "Unexpected end of JSON input".into();
            };
            if matches!(text, "undefined" | "NaN" | "Infinity" | "[object Object]") {
                return format!(r#""{text}" is not valid JSON"#);
            }
            let len = len16(text);
            let pos = position as i64;
            let left = if len > 20 && position >= 10 { "..." } else { "" };
            let right = if len > 20 && position + 10 < len { "..." } else { "" };
            let part = slice(
                text,
                if left.is_empty() { 0 } else { pos - 10 },
                (!right.is_empty()).then_some(pos + 10),
            );
            return format!(r#"Unexpected token '{token}', {left}"{part}"{right} is not valid JSON"#);
        }
    };
    format!("{problem} in JSON at position {position} (line {line} column {column})")
}
